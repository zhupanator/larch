//! `make push-check`: what takes seconds, before a push. It takes no turn and builds
//! nothing. CI judges the rest.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::checks::{KEPT, Places, linters};
use crate::host::{Host, Step};
use crate::publish::closed;
use crate::trees;

/// How long either part may take.
const LIMIT: Duration = Duration::from_secs(60);

/// Whether the larch `$2` was built from the rules that the working directory has. `$1`
/// is the root of the files that it was built from.
const SAME_RULES: &str = r#"[ -z "$(find "$1/crates/larch-lint" -newer "$2" -print -quit)" ] \
    && diff -rq "$1/crates/larch-lint" crates/larch-lint > /dev/null"#;

type Said = Result<(Option<i32>, String), String>;

/// Run the linters on the changed files, and beside them larch's own rules with a larch
/// that is there already: that of the clone, or one from the folder of any validation.
pub fn check(host: &(impl Host + Sync), root: &Path, state: &Path) -> Result<(), String> {
    let larch = larch(host, root, state)?;
    let request = root.join(format!("target/validate/push-{}", std::process::id()));
    let places = Places {
        root,
        request: &request,
    };
    let (linted, scanned) = std::thread::scope(|scope| {
        let scan = larch
            .as_ref()
            .map(|(larch, _)| scope.spawn(|| run(host, &scan(root, larch))));
        let linted = run(host, &linters(&places, true));
        let ended = |scan: std::thread::ScopedJoinHandle<'_, Said>| {
            scan.join()
                .unwrap_or_else(|_| Err("it broke off".to_owned()))
        };
        (linted, scan.map(ended))
    });
    let _ = fs::remove_dir_all(&request);
    let mut fine = judged("linters", linted);
    let same = larch.is_some_and(|(_, same)| same);
    if let Some(scanned) = scanned {
        let passed = judged("policy scan", scanned);
        if !passed && !same {
            println!(
                "the policy scan is advice only: its larch was built from other rules than \
                 this clone has"
            );
        }
        fine &= passed || !same;
    } else {
        println!("policy scan left out: there is no built larch. CI runs it");
    }
    if fine {
        println!("push-check has found nothing against a push. CI judges the rest");
        return Ok(());
    }
    Err("repair this before the push, see above".to_owned())
}

/// Closed off from the logins, as the steps of a validation.
fn run(host: &impl Host, step: &Step) -> Said {
    let mut step = closed(step)?;
    step.within = Some(LIMIT);
    host.capture(&step)
}

/// Tell what a part has found. One without a result is no fault of the code.
fn judged(name: &str, said: Said) -> bool {
    match said {
        Ok((Some(0), _)) => println!("ok {name}"),
        Ok((_, said)) => {
            println!("FAIL {name}\n{}", said.trim_end());
            return false;
        }
        Err(why) => println!("no result of the {name}: {why}. CI runs them"),
    }
    true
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

/// A built larch, and whether it has the rules of this clone. Without one that has them,
/// the newest.
fn larch(host: &impl Host, root: &Path, state: &Path) -> Result<Option<(PathBuf, bool)>, String> {
    let mut found = vec![(root.to_owned(), root.join("target/debug/larch"))];
    found.extend(trees::all(state).into_iter().map(|tree| {
        let larch = tree.join(KEPT);
        (tree, larch)
    }));
    let built = |larch: &Path| fs::metadata(larch).and_then(|file| file.modified()).ok();
    let mut found: Vec<(SystemTime, PathBuf, PathBuf)> = found
        .into_iter()
        .filter_map(|(from, larch)| Some((built(&larch)?, from, larch)))
        .collect();
    found.sort();
    for (_, from, larch) in found.iter().rev() {
        let (from, program) = (from.display().to_string(), larch.display().to_string());
        let argv = ["sh", "-c", SAME_RULES, "same", &from, &program];
        if host.capture(&Step::new("same-rules", root, &argv))?.0 == Some(0) {
            return Ok(Some((larch.clone(), true)));
        }
    }
    Ok(found.pop().map(|(_, _, larch)| (larch, false)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::starts;
    use crate::host::{CALL, Machine};
    use std::os::unix::fs::PermissionsExt;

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
    fn a_fault_fails_unless_it_comes_from_a_larch_with_other_rules() {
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
        let tree = state.join("trees/one-1/tree");
        for from in [&root, &tree] {
            file(&from.join("crates/larch-lint/rule"), "a rule");
        }
        file(
            &root.join("Makefile"),
            "validate-linters:\n\t@test ! -e fault\n",
        );
        let checked = || check(&host, &root, &state).is_ok();

        assert!(checked(), "without a larch the scan is left out");
        // Older than the rules, though they are the same.
        let long_ago = SystemTime::UNIX_EPOCH;
        let larch = tree.join(KEPT);
        file(&larch, "#!/bin/sh\nexit 1\n");
        let set = |time| {
            fs::File::options()
                .write(true)
                .open(&larch)?
                .set_modified(time)
        };
        set(long_ago).expect("its time");
        assert!(checked(), "an older larch only advises");
        set(SystemTime::now() + Duration::from_secs(5)).expect("its time");
        assert!(!checked(), "one of the same rules judges");
        file(&root.join("crates/larch-lint/rule"), "another rule");
        assert!(checked(), "one of other rules only advises");
        file(&root.join("target/debug/larch"), "#!/bin/sh\nexit 0\n");
        file(&root.join("fault"), "");
        assert!(!checked(), "a fault of the linters fails");
        assert!(
            !root
                .join("target/validate")
                .read_dir()
                .is_ok_and(|mut left| left.next().is_some())
        );
    }
}
