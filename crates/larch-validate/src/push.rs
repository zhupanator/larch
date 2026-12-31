//! `make push-check`: what a free Mac finds in a short time, before a push. It takes no
//! turn in the queue. CI judges everything before the merge.

use std::cmp::Reverse;
use std::fs;
use std::path::{Path, PathBuf};
use std::thread::ScopedJoinHandle;
use std::time::Duration;

use crate::checks::{KEPT, Places, linters};
use crate::compile;
use crate::host::{Host, Step};
use crate::publish::closed;
use crate::trees;

/// How long either part may take.
const LIMIT: Duration = Duration::from_secs(60);

/// Whether the larch `$2` was built from the rules that the working directory has. `$1`
/// is the root of the files that it was built from. Git gives a file that it changes the
/// present time, so a doubtful case is a no.
const SAME_RULES: &str = r#"newer="$(find "$1/crates/larch-lint" -newer "$2" -print -quit)" \
    && [ -z "$newer" ] && diff -rq "$1/crates/larch-lint" crates/larch-lint > /dev/null"#;

type Said = Result<(Option<i32>, String), String>;

/// Run the linters on the changed files, larch's own rules with a larch that is there
/// already, and what compiles, all beside each other. Each part goes to its end, so that
/// all faults are told together.
pub fn check(
    host: &(impl Host + Sync),
    root: &Path,
    state: &Path,
    wanted: &(impl Fn() -> bool + Sync),
) -> Result<(), String> {
    let request = root.join(format!("target/validate/push-{}", std::process::id()));
    let places = Places {
        root,
        request: &request,
    };
    let faults = std::thread::scope(|scope| {
        let scan = scope.spawn(|| policy(host, root, state));
        let compile = scope.spawn(|| compile::faults(host, root, state, wanted));
        let linted = judged("linters", run(host, &linters(&places, true)), linter_fault);
        let ended = |part: ScopedJoinHandle<'_, Vec<String>>| {
            part.join()
                .unwrap_or_else(|_| vec!["a part of push-check broke off".to_owned()])
        };
        let scan = ended(scan);
        linted
            .into_iter()
            .chain(scan)
            .chain(ended(compile))
            .collect::<Vec<_>>()
    });
    let _ = fs::remove_dir_all(&request);
    if faults.is_empty() {
        println!("push-check has found nothing against a push. CI judges the rest");
        return Ok(());
    }
    for fault in &faults {
        println!("\nFAIL {fault}");
    }
    let names: Vec<&str> = faults
        .iter()
        .filter_map(|fault| fault.lines().next())
        .collect();
    Err(format!(
        "repair all of this before the push: {}",
        names.join(", ")
    ))
}

/// Closed off from the logins, as the steps of a validation.
fn run(host: &impl Host, step: &Step) -> Said {
    let mut step = closed(step)?;
    step.within = Some(LIMIT);
    host.capture(&step)
}

/// What a part has found wrong, whose exit code is a `fault` or not. One without a result
/// is no fault of the code.
fn judged(name: &str, said: Said, fault: impl Fn(i32) -> bool) -> Option<String> {
    let why = match said {
        Ok((Some(0), _)) => {
            println!("ok {name}");
            return None;
        }
        Ok((Some(code), said)) if fault(code) => {
            return Some(format!("{name}\n{}", said.trim_end()));
        }
        Ok((code, said)) => format!("exit {code:?}\n{}", said.trim_end()),
        Err(why) => why,
    };
    println!("no result of the {name}, which CI runs too: {why}");
    None
}

/// 127 is a missing tool, which `make validate-tools` repairs. Above it a signal has ended a
/// linter.
const fn linter_fault(code: i32) -> bool {
    code <= 127
}

/// larch's own rules. Only a larch that has them judges.
fn policy(host: &impl Host, root: &Path, state: &Path) -> Vec<String> {
    let Some((from, larch, chosen_as_same)) = larch(host, root, state) else {
        println!("policy scan left out: there is no built larch. CI runs it");
        return Vec::new();
    };
    // With another code it has no reliable result.
    let found = judged("policy scan", run(host, &scan(root, &larch)), |code| {
        code == 1
    });
    let Some(fault) = found else {
        return Vec::new();
    };
    // A validation can have replaced it since it was chosen.
    if chosen_as_same && same_rules(host, root, &from, &larch) {
        return vec![fault];
    }
    println!(
        "advice only, since this larch was built from other rules than this clone has: \
         {fault}"
    );
    Vec::new()
}

/// larch's own rules. It starts the program itself, since `scripts/larch.sh` refuses one
/// of an earlier version.
fn scan(root: &Path, larch: &Path) -> Step {
    let plugin = root.display().to_string();
    Step::new(
        "policy-scan",
        root,
        &[&larch.display().to_string(), "lint", "all"],
    )
    .with_env(&[("CLAUDE_PLUGIN_ROOT".to_owned(), plugin)])
}

/// The root of the files that a larch was built from, the larch, and whether it has the rules
/// of this clone: the newest that has them, else the newest of all.
fn larch(host: &impl Host, root: &Path, state: &Path) -> Option<(PathBuf, PathBuf, bool)> {
    let mut found = vec![(root.to_owned(), root.join("target/debug/larch"))];
    found.extend(trees::all(state).into_iter().map(|tree| {
        let larch = tree.join(KEPT);
        (tree, larch)
    }));
    let built = |larch: &Path| fs::metadata(larch).and_then(|file| file.modified()).ok();
    found.retain(|(_, larch)| built(larch).is_some());
    found.sort_by_key(|(_, larch)| Reverse(built(larch)));
    let same = |one: &(PathBuf, PathBuf)| same_rules(host, root, &one.0, &one.1);
    let first = found.iter().position(same);
    let (from, larch) = found.into_iter().nth(first.unwrap_or(0))?;
    Some((from, larch, first.is_some()))
}

fn same_rules(host: &impl Host, root: &Path, from: &Path, larch: &Path) -> bool {
    let (from, larch) = (from.display().to_string(), larch.display().to_string());
    let argv = ["sh", "-c", SAME_RULES, "same", &from, &larch];
    let mut step = Step::new("same-rules", root, &argv);
    step.within = Some(Duration::from_secs(5));
    host.capture(&step).is_ok_and(|(code, _)| code == Some(0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::starts;
    use crate::host::{CALL, Machine};
    use std::os::unix::fs::PermissionsExt;
    use std::time::SystemTime;

    fn file(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().expect("a parent")).expect("directory");
        fs::write(path, text).expect("file");
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).expect("mode");
    }

    /// A step closed off from the logins needs a sandbox, and a full validation of a Mac
    /// runs this in one, in which macOS starts no other.
    fn in_a_sandbox(host: &Machine) -> bool {
        let step = closed(&Step::new("probe", Path::new("/"), &["true"])).expect("a step");
        host.capture(&step).expect("an end").0 != Some(0)
    }

    #[test]
    fn only_a_larch_with_the_same_rules_judges() {
        let _alone = starts();
        let host = Machine {
            own_groups: true,
            answer_within: CALL,
        };
        let home = tempfile::tempdir().expect("home");
        let (root, state) = (home.path().join("clone"), home.path().join("state"));
        let tree = state.join("trees/one-1/tree");
        for from in [&root, &tree] {
            file(&from.join("crates/larch-lint/rule"), "a rule");
        }
        let chosen = || {
            let (from, _, same) = larch(&host, &root, &state)?;
            Some((from == tree, same))
        };
        assert_eq!(chosen(), None);

        let set = |larch: &Path, time| {
            let larch = fs::File::options().write(true).open(larch);
            larch
                .and_then(|larch| larch.set_modified(time))
                .expect("its time");
        };
        let now = SystemTime::now();
        let kept = tree.join(KEPT);
        file(&kept, "#!/bin/sh\nexit 1\n");
        set(&kept, now - Duration::from_secs(60));
        assert_eq!(chosen(), Some((true, false)), "it is older than the rules");
        set(&kept, now + Duration::from_secs(60));
        assert_eq!(chosen(), Some((true, true)));
        assert!(!same_rules(&host, &root, &tree, &tree.join("gone")));

        // The clone's own is newer, but was built before its rules.
        let own = root.join("target/debug/larch");
        file(&own, "#!/bin/sh\nexit 0\n");
        set(&own, now + Duration::from_secs(90));
        let rule = fs::File::options()
            .write(true)
            .open(root.join("crates/larch-lint/rule"));
        let later = now + Duration::from_secs(120);
        rule.and_then(|rule| rule.set_modified(later))
            .expect("its time");
        assert_eq!(chosen(), Some((true, true)));
        file(&root.join("crates/larch-lint/rule"), "another rule");
        assert_eq!(chosen(), Some((false, true)));
        fs::remove_file(&own).expect("gone");
        assert_eq!(chosen(), Some((true, false)));
    }

    #[test]
    fn a_part_without_a_result_is_no_fault() {
        let scan = |code: Option<i32>| judged("scan", Ok((code, String::new())), |code| code == 1);
        assert_eq!([Some(0), Some(2), None].map(scan), [None, None, None]);
        assert_eq!(scan(Some(1)).as_deref(), Some("scan\n"));
        assert_eq!(judged("scan", Err("late".to_owned()), |_| true), None);
        assert!(linter_fault(2) && linter_fault(127) && !linter_fault(137));
    }

    #[test]
    fn a_fault_fails_and_an_advice_does_not() {
        let _alone = starts();
        let host = Machine {
            own_groups: true,
            answer_within: CALL,
        };
        if in_a_sandbox(&host) {
            println!("skipped: this runs in a sandbox already");
            return;
        }
        let home = tempfile::tempdir().expect("home");
        let (root, state) = (home.path().join("clone"), home.path().join("state"));
        file(&root.join("crates/larch-lint/rule"), "a rule");
        file(
            &root.join("Makefile"),
            "validate-linters:\n\t@test ! -e fault\n",
        );
        let checked = || check(&host, &root, &state, &|| true).is_ok();
        assert!(checked(), "without a larch the scan is left out");

        let rule = root.join("crates/larch-lint/rule");
        file(&root.join("target/debug/larch"), "#!/bin/sh\nexit 1\n");
        assert!(!checked(), "its larch judges");
        let rule = fs::File::options().write(true).open(rule).expect("a rule");
        let later = SystemTime::now() + Duration::from_secs(60);
        rule.set_modified(later).expect("its time");
        assert!(checked(), "a larch of other rules advises");
        // It is replaced by one of the same rules while it runs.
        let touch = "#!/bin/sh\ntouch -t 209901010000 target/debug/larch\nexit 1\n";
        file(&root.join("target/debug/larch"), touch);
        assert!(checked(), "it still only advises");
        fs::remove_file(root.join("target/debug/larch")).expect("gone");
        file(&root.join("fault"), "");
        assert!(!checked(), "a fault of the linters fails");
        let left = fs::read_dir(root.join("target/validate")).map_or(0, Iterator::count);
        assert_eq!(left, 0);
    }
}
