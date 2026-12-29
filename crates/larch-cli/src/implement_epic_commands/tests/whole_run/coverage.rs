//! Rule 11, the coverage gate: every `implement-epic` verb the v2 briefs
//! name is called by some scenario, so a brief can't name a path no whole
//! run takes.
use super::{
    admission::admission,
    body_cap::body_cap,
    children::children,
    harness::{Harness, plugin_root},
    migrated::{finished, live},
    plan_to_done::plan_to_done,
    protocol_one::drains,
    review_calls::review_calls,
    scenario_a::scenario_a,
    scenario_b,
    scenario_c::scenario_c,
    scenario_d::scenario_d,
    scenario_e::scenario_e,
    scenario_f::scenario_f,
    scenario_g::scenario_g,
    scenario_h::scenario_h,
    scenario_i::scenario_i,
    scenario_j::scenario_j,
    switch::across_the_switch,
};
use larch_core::implement_epic::{brief::verbs_named, forge::ForgeKind};
use std::{
    collections::BTreeSet,
    fs,
    thread::{self, Builder, Scope, ScopedJoinHandle},
};

/// A scenario: its name and its script on one forge.
type Scenario = (&'static str, fn(ForgeKind) -> Harness);

/// Every scenario the gate counts.
const SCENARIOS: &[Scenario] = &[
    ("admission", admission),
    ("review calls", review_calls),
    ("plan to done", plan_to_done),
    ("a. plan to done", scenario_a),
    ("b. outages and a red", scenario_b::outages),
    ("b. every review round", scenario_b::rounds),
    ("b. every kind of round", scenario_b::round_kinds),
    ("c. a conflict round", scenario_c),
    ("d. a lift by each authorization", scenario_d),
    ("e. a split", scenario_e),
    ("f. a limited run", scenario_f),
    ("g. owners in trouble", scenario_g),
    ("h. work outside steps", scenario_h),
    ("i. under the debugger", scenario_i),
    ("j. a move to a patched copy", scenario_j),
    ("child issues", children),
    ("6. the body cap's worst case", body_cap),
    ("7. the finished v58 epic", finished),
    ("7. the live v58 epic", live),
    ("8. across the switch", across_the_switch),
    ("9. a version-58 session drains", drains),
];

/// The verbs the v2 briefs name that no scenario calls yet, each owed by a
/// scenario still to be written (#9210). The gate fails when a verb outside
/// this list goes uncalled and when a verb in it is called, so the list only
/// shrinks; the gate is whole once it is empty.
const NOT_YET_CALLED: &[&str] = &[];

/// The verbs the shipped v2 briefs and the loop driver's text, `SKILL.md`
/// since the switch (#9211), name.
fn named() -> BTreeSet<String> {
    let skill = plugin_root().join("skills/implement-epic");
    let dir = skill.join("references/v2");
    let mut verbs = BTreeSet::new();
    verbs.extend(verbs_named(
        &fs::read_to_string(skill.join("SKILL.md")).expect("SKILL.md"),
    ));
    for entry in fs::read_dir(&dir).expect("v2 briefs") {
        let path = entry.expect("entry").path();
        if path.extension().is_some_and(|extension| extension == "md") {
            verbs.extend(verbs_named(&fs::read_to_string(&path).expect("brief")));
        }
    }
    verbs
}

/// The most work ([`Harness::work`]) one run of every scenario on the fake
/// GitHub forge may do. It is a limit on work, with acceptance 5's five
/// minutes on CI as the target: a call that gets slower leaves the count as it
/// was. It is not a time because a time also measures what else the machine
/// runs: nine scenarios once went over a 100 s budget on a loaded one
/// (#9491). One run does about 2,450.
const ONE_RUN_WORK: usize = 3_500;

/// What each scenario's run on the fake GitHub forge did, in the order of
/// [`SCENARIOS`]. The scenario's own test holds its line to be right, so the
/// gate reads the lines and runs nothing (#10146).
const LISTED: &str = include_str!("fixtures/scenarios.txt");

/// A scenario's line in [`LISTED`]: its name, its work and the verbs it called,
/// with a tab between each two.
fn line(name: &str, harness: &Harness) -> String {
    let verbs: BTreeSet<String> = harness.verbs().into_iter().collect();
    let mut line = format!("{name}\t{}", harness.work());
    for verb in verbs {
        line.push('\t');
        line.push_str(&verb);
    }
    line
}

/// What a line of [`LISTED`] says that its scenario did.
#[cfg(test)]
struct Done {
    name: &'static str,
    work: usize,
    verbs: BTreeSet<String>,
}

#[cfg(test)]
impl Done {
    fn listed() -> Vec<Self> {
        LISTED
            .lines()
            .map(|line| {
                let mut fields = line.split('\t');
                Self {
                    name: fields.next().expect("a name"),
                    work: fields.next().expect("work").parse().expect("a number"),
                    verbs: fields.map(str::to_owned).collect(),
                }
            })
            .collect()
    }
}

/// Start `work` on a thread of the running test, by its name: a panic, a sample
/// and a count of programs then say whose thread it is (#10146).
pub fn spawn_in_test<'scope, T: Send + 'scope>(
    scope: &'scope Scope<'scope, '_>,
    work: impl FnOnce() -> T + Send + 'scope,
) -> ScopedJoinHandle<'scope, T> {
    let name = thread::current().name().unwrap_or("whole_run").to_owned();
    Builder::new()
        .name(name)
        .spawn_scoped(scope, work)
        .expect("a thread")
}

/// A scenario's test: the scenario `name` passes on the fake GitHub forge
/// and on the fake GitLab forge, the two runs side by side, and did on GitHub
/// what [`LISTED`] says.
pub fn passes(name: &str) {
    let (_, scenario) = SCENARIOS
        .iter()
        .find(|(listed, _)| *listed == name)
        .unwrap_or_else(|| panic!("no scenario `{name}`"));
    let kinds = [ForgeKind::GitHub, ForgeKind::GitLab];
    let [on_github, on_gitlab] = thread::scope(|scope| {
        kinds
            .map(|kind| spawn_in_test(scope, move || line(name, &scenario(kind))))
            .map(ScopedJoinHandle::join)
    });
    assert!(on_gitlab.is_ok(), "{name} failed on GitLab");
    let done = on_github.unwrap_or_else(|_| panic!("{name} failed on GitHub"));
    assert!(
        LISTED.lines().any(|listed| listed == done),
        "{name} does now what fixtures/scenarios.txt doesn't list. If that is meant, its line is:\n{done}"
    );
}

/// The gate: every named verb called, but for those still `pending`, and
/// none of those called.
fn gate(
    named: &BTreeSet<String>,
    called: &BTreeSet<String>,
    pending: &[&str],
) -> Result<(), String> {
    let uncalled: Vec<&String> = named
        .iter()
        .filter(|verb| !called.contains(*verb) && !pending.contains(&verb.as_str()))
        .collect();
    let now_called: Vec<&&str> = pending
        .iter()
        .filter(|verb| called.contains(**verb))
        .collect();
    let gone: Vec<&&str> = pending
        .iter()
        .filter(|verb| !named.contains(**verb))
        .collect();
    if uncalled.is_empty() && now_called.is_empty() && gone.is_empty() {
        return Ok(());
    }
    Err(format!(
        "named by a v2 brief but called by no scenario: {uncalled:?}; called now, so off the pending list: {now_called:?}; pending but named by no brief: {gone:?}"
    ))
}

#[cfg(test)]
mod tests {
    use super::{Done, NOT_YET_CALLED, ONE_RUN_WORK, SCENARIOS, gate, named, plugin_root};
    use std::{collections::BTreeSet, fs};

    /// The verbs that `done` called, without those of the scenario `left_out`.
    fn called(done: &[Done], left_out: Option<&str>) -> BTreeSet<String> {
        done.iter()
            .filter(|done| Some(done.name) != left_out)
            .flat_map(|done| done.verbs.iter().cloned())
            .collect()
    }

    /// The gate reads what each scenario's own test checks, so each must have
    /// one.
    #[test]
    fn every_scenario_is_listed_and_has_its_test() {
        let names: Vec<&str> = SCENARIOS.iter().map(|(name, _)| *name).collect();
        let listed: Vec<&str> = Done::listed().iter().map(|done| done.name).collect();
        assert_eq!(listed, names);
        let folder = plugin_root().join(file!()).with_file_name("");
        let sources: String = fs::read_dir(folder)
            .expect("scenarios")
            .map(|entry| entry.expect("entry").path())
            .filter(|path| path.extension().is_some_and(|kind| kind == "rs"))
            .map(|path| fs::read_to_string(path).expect("scenario"))
            .collect();
        for name in names {
            assert!(
                sources.contains(&format!("passes(\"{name}\");")),
                "{name} has no test"
            );
        }
    }

    /// Rule 11 and acceptances 4 and 5: the gate passes within its work, and
    /// fails when any one scenario is removed.
    #[test]
    fn every_verb_a_v2_brief_names_is_called_by_a_scenario() {
        let named = named();
        assert!(named.len() > 50, "{named:?}");
        let done = Done::listed();
        let total: usize = done.iter().map(|done| done.work).sum();
        assert!(
            total <= ONE_RUN_WORK,
            "one run of every scenario did {total} calls, over {ONE_RUN_WORK}"
        );
        assert_eq!(gate(&named, &called(&done, None), NOT_YET_CALLED), Ok(()));
        for Done { name, verbs, .. } in &done {
            let without = called(&done, Some(name));
            let only_here: Vec<&String> = verbs
                .iter()
                .filter(|verb| {
                    named.contains(*verb)
                        && !without.contains(*verb)
                        && !NOT_YET_CALLED.contains(&verb.as_str())
                })
                .collect();
            if !only_here.is_empty() {
                let failed = gate(&named, &without, NOT_YET_CALLED).expect_err(name);
                for verb in only_here {
                    assert!(failed.contains(&format!("\"{verb}\"")), "{name}: {failed}");
                }
            }
        }
        let failed = gate(&named, &BTreeSet::new(), NOT_YET_CALLED).expect_err("no scenario");
        assert!(failed.contains("\"loop-start\""), "{failed}");
    }
}
