//! One comparison on complete trees (#9761), and everything protocol 2 decides
//! with it, on both fake forges: `checks same`, the review gate, `land
//! --check`, the landing, recording a landed head, and the reuse of an
//! operator's lift.
//!
//! The comparison itself is proved on the stored repository
//! `StoredGit::Changes`: [`compared`] and [`fetched`] replay and fetch with
//! [`RecordedGit`], whose answers `tests/recorded_git.rs` of `larch-test-support`
//! compares with the installed `git`. Everything that asks for it gets [`recorded_same`], which judges by
//! the answers `git` gave when that repository was stored, and starts nothing.
#[cfg(test)]
mod real_trees_tests {
    use super::super::{
        FakeWorkspace, block_on, in_turn,
        lifts_landing::lifts_landing_tests::{By, Lifting},
        names, reviewed_at,
        reviewed_gate::reviewed_gate_tests::Gate,
    };
    use crate::implement_epic_commands::{
        CheckWorkerArgs, LandArgs, Outcome, ReviewedArgs,
        checks::{self, ChecksArgs},
        landing::{land_given, land_verb, record_landing},
        lift_carry::{Bare, resolved_paths},
        locks::set_test_locks,
        programs::{set_test_programs, with_test_programs},
        resolving::{ResolutionArgs, resolution_with},
        reviewing::reviewed,
        same::{LocalGit, first_same},
        steps::check_worker,
    };
    use clap::Parser;
    use larch_adapters::GixRepository;
    use larch_core::{
        ChildEnvironment, ObjectId, RepositoryRead as _, Revision,
        implement_epic::{
            caps::LastFix,
            forge::{ChangeState, Failure, FailureKind, ForgeKind},
            identity::{ObjectSource, Target, head_ref},
            operator_answers::Carry,
            reviewed::{self as gate_rules, HandMerge},
            same::{self as rule, SameGit},
            table::StepKind,
        },
    };
    use larch_test_support::{
        AnsweringRunner, AskedCommand, ProcessOutputBuilder, RecordedGit, StoredGit,
    };
    use std::{
        collections::{BTreeMap, BTreeSet},
        fs,
        path::{Path, PathBuf},
        sync::{Arc, LazyLock},
    };

    const KINDS: [ForgeKind; 2] = [ForgeKind::GitHub, ForgeKind::GitLab];

    #[derive(Parser)]
    struct ChecksCli {
        #[command(flatten)]
        args: ChecksArgs,
    }

    /// What every caller must make of a new head.
    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    enum Want {
        Same,
        Changed,
        /// The comparison could not be made.
        Unread,
    }

    /// What the clone URL of a project that serves only recorded answers starts
    /// with; the case's name follows. It is a folder that is not there, so what
    /// fetches from it all the same fails on this host.
    const RECORDED: &str = "/nonexistent/recorded/";

    /// `git`'s answers about `StoredGit::Changes`, by the first word of a line
    /// and the ids it asks about.
    static ANSWERS: LazyLock<BTreeMap<String, Vec<&str>>> = LazyLock::new(|| {
        let mut answers = BTreeMap::new();
        for line in StoredGit::Changes.answers().lines() {
            let words: Vec<&str> = line.split(' ').collect();
            let asked = match words[0] {
                "ref" | "commit" | "resolved" => 2,
                _ => 3,
            };
            let (key, said) = words.split_at(asked);
            assert!(
                answers.insert(key.join(" "), said.to_vec()).is_none(),
                "{line}"
            );
        }
        answers
    });

    fn answer(kind: &str, asked: &[&str]) -> Result<&'static [&'static str], String> {
        let key = format!("{kind} {}", asked.join(" "));
        let found = ANSWERS.get(&key).map(Vec::as_slice);
        found.ok_or_else(|| format!("no recorded {key}"))
    }

    /// The recorded answers as the comparison's `git`.
    struct Recorded;

    impl Recorded {
        fn bases(left: &str, right: &str) -> Result<Vec<String>, String> {
            if left == right {
                return Ok(vec![left.to_owned()]);
            }
            let bases = answer("bases", &[left.min(right), left.max(right)])?;
            Ok(bases.iter().map(|&base| base.to_owned()).collect())
        }
    }

    impl SameGit for Recorded {
        fn merge_base(&self, left: &str, right: &str) -> Result<String, String> {
            match Self::bases(left, right)?.as_slice() {
                [base] => Ok(base.clone()),
                bases => Err(format!("{} merge bases", bases.len())),
            }
        }

        fn is_ancestor(&self, ancestor: &str, descendant: &str) -> Result<bool, String> {
            Ok(Self::bases(ancestor, descendant)? == [ancestor])
        }

        fn replay(&self, before: &str, base: &str) -> Result<Option<String>, String> {
            match answer("merge", &[before, base])? {
                // larch merges the rows of a table itself.
                ["conflict", paths @ ..] if paths.iter().any(|path| path.contains(".md")) => {
                    Err("git has no answer about rows".to_owned())
                }
                ["conflict", ..] => Ok(None),
                tree => Ok(Some(tree[0].to_owned())),
            }
        }

        fn tree(&self, commit: &str) -> Result<String, String> {
            Ok(answer("commit", &[commit])?[0].to_owned())
        }
    }

    /// `first_same` with the recorded answers in place of a fetch and a replay:
    /// larch's own rule on what `git` said.
    fn recorded_same(
        source: &ObjectSource,
        pairs: &[(String, String)],
    ) -> Result<Option<usize>, Failure> {
        recorded(source, pairs).map_err(|why| Failure::new(FailureKind::Other, why))
    }

    fn recorded(
        source: &ObjectSource,
        pairs: &[(String, String)],
    ) -> Result<Option<usize>, String> {
        let case = source.url.strip_prefix(RECORDED).ok_or("another project")?;
        if !["refs/pull/7/head", "refs/merge-requests/7/head"].contains(&source.head_ref.as_str()) {
            return Err(format!("no {}", source.head_ref));
        }
        let target = match &source.target {
            Target::Branch(branch) => answer("ref", &[&format!("{case}/{branch}")])?[0],
            Target::Commit(commit) => commit,
        };
        // Every commit is read before any is compared.
        for (reviewed, head) in pairs {
            Recorded.tree(reviewed)?;
            Recorded.tree(head)?;
        }
        for (index, (reviewed, head)) in pairs.iter().enumerate() {
            if rule::judge(&Recorded, target, reviewed, head)? == rule::Verdict::Same {
                return Ok(Some(index));
            }
        }
        Ok(None)
    }

    /// `resolved_paths` from the recorded answers.
    fn recorded_paths(_: &ObjectSource, merges: &[HandMerge]) -> Result<Vec<String>, String> {
        let mut paths = Vec::new();
        for merge in merges {
            assert_eq!(answer("commit", &[&merge.id])?.len(), 3, "a merge");
            let resolved = answer("resolved", &[&merge.id])?;
            paths.extend(resolved.iter().map(|&path| path.to_owned()));
        }
        paths.sort();
        paths.dedup();
        Ok(paths)
    }

    /// One pull request of `StoredGit::Changes`.
    #[derive(Clone, Copy)]
    struct Case(&'static str);

    impl Case {
        fn id(self, name: &str) -> String {
            let name = format!("{}/{name}", self.0);
            answer("ref", &[&name]).expect("a stored commit")[0].to_owned()
        }

        fn ids<const N: usize>(self, names: [&str; N]) -> [String; N] {
            names.map(|name| self.id(name))
        }
    }

    /// A private copy of the stored repository, which starts no `git`.
    struct Stored {
        dir: tempfile::TempDir,
        repo: PathBuf,
    }

    impl Stored {
        fn new() -> Self {
            set_test_programs(Arc::new(RecordedGit::new("real_trees")));
            let dir = tempfile::tempdir().expect("tempdir");
            let repo = dir.path().join("repo");
            let unpacked = StoredGit::Changes.unpack("repo", &repo, dir.path());
            unpacked.expect("unpack");
            Self { dir, repo }
        }

        /// Serve `case`, its target as `main` and the PR's `head`.
        fn source(&self, case: Case, kind: ForgeKind, head: &str) -> ObjectSource {
            let name = head_ref(kind, &format!("a/b{}7", names(kind).change)).expect("a PR");
            for (name, id) in [("refs/heads/main", &*case.id("main")), (&name, head)] {
                let file = self.repo.join(".git").join(name);
                fs::create_dir_all(file.parent().expect("folder")).expect("folder");
                fs::write(file, format!("{id}\n")).expect("ref");
            }
            ObjectSource {
                url: self.repo.display().to_string(),
                head_ref: name,
                target: Target::Branch("main".to_owned()),
            }
        }

        /// `checks same` in the owner's clone.
        fn checks_same(&self, case: Case, reviewed: &str, head: &str) -> Want {
            let clone = self.repo.display().to_string();
            let target = format!("{}/main", case.0);
            let mut args = vec!["checks", "same", "--clone", &clone, "--target", &target];
            args.extend(["--before", reviewed, "--head", head]);
            let cli = ChecksCli::try_parse_from(args).expect("parses");
            match checks::checks(&cli.args) {
                Err(_) => Want::Unread,
                Ok(outcome) if outcome.lines[0].starts_with("same ") => Want::Same,
                Ok(_) => Want::Changed,
            }
        }
    }

    fn judged(answer: &Result<Option<usize>, Failure>) -> Want {
        match answer {
            Err(_) => Want::Unread,
            Ok(Some(0)) => Want::Same,
            Ok(None) => Want::Changed,
            Ok(other) => panic!("no such pair: {other:?}"),
        }
    }

    /// A step reviewed at `reviewed` whose one PR stands at `head`, its
    /// approval lifted at that head.
    fn moved(case: Case, kind: ForgeKind, reviewed: &str, head: &str) -> Lifting {
        moved_lifted(case, kind, reviewed, head, head)
    }

    fn moved_lifted(
        case: Case,
        kind: ForgeKind,
        reviewed: &str,
        lifted: &str,
        head: &str,
    ) -> Lifting {
        let step = lifting(case, kind, lifted, head);
        let mut table = step.world.run.table().expect("table");
        table.get_mut("s1").expect("s1").head = vec![reviewed.to_owned()];
        step.world.run.save_table(&table).expect("table");
        reviewed_at(&step.world.run.step_dir("s1").expect("dir"), reviewed);
        step
    }

    fn lifting(case: Case, kind: ForgeKind, lifted: &str, head: &str) -> Lifting {
        let step = Lifting::at(kind, StepKind::Issue, By::Answer, head, lifted);
        let mut state = step.world.forge.state();
        let settings = state.settings.get_mut(names(kind).lib);
        settings.expect("project").clone_url = format!("{RECORDED}{}", case.0);
        state.tree_judge = Some(recorded_same);
        drop(state);
        step
    }

    fn gate(step: &Lifting, prs: &[&str], heads: &[&str]) -> Want {
        gate_merged(step, prs, heads, &[])
    }

    /// The gate with the merge commits a hand-back claims.
    fn gate_merged(step: &Lifting, prs: &[&str], heads: &[&str], merged: &[&str]) -> Want {
        let owned = |items: &[&str]| items.iter().map(|&item| item.to_owned()).collect();
        let outcome = reviewed(&ReviewedArgs {
            run: step.world.run.dir.clone(),
            step: "s1".to_owned(),
            prs: owned(prs),
            heads: owned(heads),
            merged: owned(merged),
            fetch: false,
        });
        match outcome {
            Err(_) => Want::Unread,
            Ok(outcome) if outcome.code == 0 => Want::Same,
            Ok(_) => Want::Changed,
        }
    }

    fn last(lines: &[String]) -> String {
        lines.last().cloned().unwrap_or_default()
    }

    fn land_check(step: &Lifting, prs: &[&str], heads: &[&str]) -> String {
        let owned = |items: &[&str]| items.iter().map(|&item| item.to_owned()).collect();
        set_test_locks(Some(step.world.run.dir.join("locks")));
        let outcome = land_verb(&LandArgs {
            run: step.world.run.dir.clone(),
            step: "s1".to_owned(),
            prs: owned(prs),
            heads: owned(heads),
            check: true,
        })
        .expect("check");
        set_test_locks(None);
        last(&outcome.lines)
    }

    /// The comparison that replays, and the one by the stored answers.
    fn compared(case: Case, reviewed: &str, head: &str, want: Want) {
        let found = Stored::new().checks_same(case, reviewed, head);
        assert_eq!(found, want, "{}: checks same", case.0);
        let source = ObjectSource {
            url: format!("{RECORDED}{}", case.0),
            head_ref: "refs/pull/7/head".to_owned(),
            target: Target::Branch("main".to_owned()),
        };
        let pair = [(reviewed.to_owned(), head.to_owned())];
        let found = recorded_same(&source, &pair);
        assert_eq!(judged(&found), want, "{}: recorded: {found:?}", case.0);
    }

    /// The comparison each forge is bound to, which fetches what it reads.
    fn fetched(case: Case, reviewed: &str, head: &str, want: Want) {
        let stored = Stored::new();
        for kind in KINDS {
            let source = stored.source(case, kind, head);
            let found = first_same(&source, &[(reviewed.to_owned(), head.to_owned())]);
            assert_eq!(judged(&found), want, "{kind:?}: {found:?}");
        }
    }

    /// Every caller's answer about `head`, for a change reviewed, and an
    /// approval lifted, at `reviewed`. Its callers show each answer on both forges.
    fn everywhere(case: Case, kind: ForgeKind, reviewed: &str, head: &str, want: Want) {
        compared(case, reviewed, head, want);
        // Lifted at the reviewed head, where a landing authorizes first, no
        // verdict needs a `lift-carry`. The reverse is no use: a head that
        // took `main` in is the same change, but not the other way round.
        let step = moved_lifted(case, kind, reviewed, reviewed, head);
        let pr = step.pr.as_str();
        let findings = step.world.run.dir.join("steps/s1/findings-1.md");
        let before = fs::read_to_string(&findings).expect("round file");
        assert_eq!(gate(&step, &[pr], &[head]), want, "{kind:?}: the gate");
        let after = fs::read_to_string(&findings).expect("round file");
        assert_eq!(after, before, "a run's own round files serve as they are");

        let line = land_check(&step, &[pr], &[reviewed]);
        let expected = match want {
            Want::Same => "approval ",
            Want::Changed => "blocked head-moved ",
            Want::Unread => "blocked the heads can't be compared: ",
        };
        assert!(line.starts_with(expected), "{kind:?}: land --check: {line}");

        let output = format!("head {pr} {head} -\nblocked tries 5\n");
        let recorded = record_landing(step.world.dyn_forge(), &step.world.run, "s1", &output);
        let recorded = block_on(recorded);
        assert_eq!(recorded.is_err(), want == Want::Unread, "{recorded:?}");
        let table = step.world.run.table().expect("table");
        let kept = if want == Want::Same { head } else { reviewed };
        assert_eq!(
            table.get("s1").expect("s1").head,
            [kept],
            "{kind:?}: record"
        );

        let step = moved_lifted(case, kind, reviewed, reviewed, head);
        let line = last(&step.land());
        let expected = match want {
            Want::Same => "merged s1".to_owned(),
            Want::Changed => format!("conflict {pr} {head} doesn't make the reviewed change"),
            Want::Unread => format!("blocked {pr} {head}: its change can't be read: "),
        };
        assert!(line.starts_with(&expected), "{kind:?}: land: {line}");

        // Only an equal tree reuses the lift with no `lift-carry`.
        if want == Want::Same {
            let step = lifting(case, kind, reviewed, head);
            let record = step.world.run.dir.join("steps/s1/carry-1.txt");
            assert_eq!(last(&step.land()), "merged s1", "{kind:?}: lift");
            assert!(step.lifted() && !record.exists(), "{kind:?}: lift");
        }
    }

    /// `lift-carry` reads the PR's commits, so this runs on what is served.
    #[test]
    fn a_lift_is_not_reused_for_another_change_or_an_unread_one() {
        let case = Case("moved");
        let [reviewed, head] = case.ids(["reviewed", "head"]);
        for (kind, lifted) in [
            (ForgeKind::GitHub, reviewed.as_str()),
            (ForgeKind::GitLab, &reviewed),
            (ForgeKind::GitHub, &"1".repeat(40)),
        ] {
            let stored = Stored::new();
            let step = lifting(case, kind, lifted, &head);
            let mut state = step.world.forge.state();
            let settings = state.settings.get_mut(names(kind).lib);
            settings.expect("project").clone_url = stored.source(case, kind, &head).url;
            state.tree_judge = Some(first_same);
            drop(state);
            let line = last(&step.land());
            let refused = format!("review-required {} lift not carried: ", step.pr);
            assert!(line.starts_with(&refused), "{kind:?}: lift: {line}");
            assert!(!step.lifted(), "{kind:?}: lift");
        }
    }

    /// Every commit, merge base and tree that larch reads itself is what `git`
    /// answered when the repository was stored.
    #[test]
    fn larch_reads_the_stored_commits_as_git_does() {
        let stored = Stored::new();
        let git = LocalGit::open(&stored.repo).expect("open");
        let repository = GixRepository::open_ignoring_environment(&stored.repo).expect("open");
        let id = |name: &str| {
            let found = repository.resolve_revision(&Revision::new(name));
            found.expect("a commit")
        };
        let hex = |ids: &[ObjectId]| ids.iter().map(ObjectId::to_hex).collect::<Vec<_>>();
        let mut read = BTreeMap::new();
        // Each question opens the repository again, so a commit's id is looked
        // up once, and the comparison's own words for an answer once for each
        // number of bases.
        let mut ids = BTreeMap::new();
        let mut worded = BTreeSet::new();
        for (key, said) in &*ANSWERS {
            let words: Vec<&str> = key.split(' ').collect();
            let (kind, one) = (words[0], words[1]);
            *read.entry(kind).or_insert(0) += 1;
            match kind {
                "ref" => assert_eq!(id(&format!("refs/heads/{one}")).to_hex(), said[0]),
                "commit" => {
                    assert_eq!(git.tree(one).expect("tree"), said[0]);
                    let parents = said[1..].iter().enumerate();
                    for (at, parent) in parents {
                        assert_eq!(id(&format!("{one}^{}", at + 1)).to_hex(), *parent);
                    }
                }
                "bases" => {
                    let other = words[2];
                    for name in [one, other] {
                        ids.entry(name).or_insert_with(|| id(name));
                    }
                    let bases = repository.merge_bases(&ids[one], &ids[other]);
                    let mut bases = hex(&bases.expect("bases"));
                    bases.sort();
                    assert_eq!(bases, *said, "{one} {other}");
                    let first = worded.insert(said.len());
                    if first {
                        let recorded = Recorded.merge_base(one, other);
                        assert_eq!(git.merge_base(one, other).ok(), recorded.ok());
                    }
                    for (up, down) in [(one, other), (other, one)] {
                        let recorded = Recorded.is_ancestor(up, down);
                        let found = repository.is_ancestor(&ids[up], &ids[down]);
                        assert_eq!(found.expect("read"), recorded.clone().expect("recorded"));
                        if first {
                            assert_eq!(git.is_ancestor(up, down), recorded);
                        }
                    }
                }
                _ => {}
            }
        }
        for kind in ["ref", "commit", "bases"] {
            assert!(read[kind] > 40, "{read:?}");
        }
        assert_eq!(worded, BTreeSet::from([1, 2]));
    }

    /// The paths a reviewer must read of a merge resolved by hand.
    #[test]
    fn the_paths_resolved_by_hand_are_read_with_git() {
        let stored = Stored::new();
        for (case, want) in [("capped-by-hand", &["f"][..]), ("capped-merge", &[])] {
            let case = Case(case);
            let head = case.id("head");
            let source = stored.source(case, ForgeKind::GitHub, &head);
            let merges = [HandMerge {
                parent: case.id("fix"),
                target: case.id("main"),
                id: head,
            }];
            let paths = resolved_paths(&source, &merges).expect("read");
            assert_eq!(paths, want, "{}", case.0);
            assert_eq!(recorded_paths(&source, &merges), Ok(paths));
        }
    }

    #[test]
    fn an_edit_moved_between_identical_contexts_is_another_change_everywhere() {
        let case = Case("moved");
        let [reviewed, head, again] = case.ids(["reviewed", "head", "again"]);
        everywhere(case, ForgeKind::GitHub, &reviewed, &head, Want::Changed);
        // The same tree on the same base, committed again, is the change.
        everywhere(case, ForgeKind::GitLab, &reviewed, &again, Want::Same);
    }

    #[test]
    fn reordered_additions_reuse_no_answer() {
        let case = Case("reordered");
        let [reviewed, head] = case.ids(["reviewed", "head"]);
        everywhere(case, ForgeKind::GitLab, &reviewed, &head, Want::Changed);
    }

    #[test]
    fn a_clean_update_or_rebase_is_the_same_change_and_a_kept_mode_and_binary_too() {
        for (kind, case) in in_turn([Case("merged"), Case("rebased")]) {
            let [reviewed, head] = case.ids(["reviewed", "head"]);
            everywhere(case, kind, &reviewed, &head, Want::Same);
        }
        let case = Case("merged");
        fetched(case, &case.id("reviewed"), &case.id("head"), Want::Same);
    }

    /// The step's forge holds `ids`, commits of a case: each one's parents, and
    /// the commits up to it that `main` lacks.
    fn history(case: Case, step: &Lifting, ids: &[&String]) {
        let project = step.pr.split(['#', '!']).next().expect("project");
        let mut state = step.world.forge.state();
        let base = state.changes[&step.pr].base.clone();
        let listed = |ids: &[&str]| ids.iter().map(|&id| id.to_owned()).collect();
        for id in ids {
            let commits = answer("own", &[id, case.0]).expect("recorded");
            let key = format!("{project}:{base}...{id}");
            state.histories.insert(key, listed(commits));
            let commit = answer("commit", &[id]).expect("recorded");
            let key = format!("{project}@{id}");
            state.parents.insert(key, listed(&commit[1..]));
        }
        drop(state);
    }

    /// What `decide` makes of the last fix `sha` for a finding kept at
    /// `before`, the PR now at `head`.
    fn last_fix(
        step: &Lifting,
        before: &str,
        sha: &str,
        head: &String,
    ) -> Result<(String, String), String> {
        let fix = LastFix {
            round: 5,
            sha: sha.to_owned(),
            before: vec![before.to_owned()],
            checked: None,
        };
        let files = std::collections::BTreeMap::new();
        let judged = gate_rules::Step {
            name: "s1",
            kind: StepKind::Issue,
            files: &files,
            usage: None,
            prs: std::slice::from_ref(&step.pr),
            heads: std::slice::from_ref(head),
            migrated: false,
            recheck: None,
            issue: None,
        };
        let forge = step.world.dyn_forge();
        block_on(gate_rules::verify_fix(forge, &judged, &fix)).expect("read")
    }

    /// #9766: a commit the finding was kept at, rebased unchanged onto a
    /// target that moved, is no last fix; a new commit on top of it is.
    #[test]
    fn an_unchanged_rebase_is_no_last_fix() {
        let case = Case("rebased-fix");
        let [first, kept, below, rebased, head] =
            case.ids(["first", "kept", "below", "rebased", "head"]);
        for kind in KINDS {
            let step = moved(case, kind, &kept, &head);
            history(case, &step, &[&first, &kept, &below, &rebased, &head]);
            let verify = |before: &str, sha: &str| last_fix(&step, before, sha, &head);
            // Kept before the rebase and cited after it, and the other way.
            for (before, sha) in [(&kept, &below), (&kept, &rebased), (&rebased, &first)] {
                let fault = verify(before, sha).expect_err("a rebase alone");
                assert!(
                    fault.contains("already, where the finding was kept"),
                    "{kind:?}: {fault}"
                );
            }
            let found = verify(&kept, &head);
            assert_eq!(found, Ok((head.clone(), step.pr.clone())), "{kind:?}");
        }
    }

    /// #9850: a merge of the target alone, whichever parent comes first, is no
    /// last fix. A fix before or after one is, as is a merge that brings a fix.
    #[test]
    fn a_merge_of_the_target_alone_is_no_last_fix() {
        let case = Case("target-merges");
        let [first, kept, merge, fix, again] = case.ids(["first", "kept", "merge", "fix", "again"]);
        let [side, brought, edited, turned] = case.ids(["side", "brought", "edited", "turned"]);
        let ids = [
            &first, &kept, &merge, &fix, &again, &side, &brought, &edited, &turned,
        ];
        for kind in KINDS {
            let step = moved(case, kind, &kept, &turned);
            history(case, &step, &ids);
            // The merge the only commit since, and later ones over a fix.
            for (sha, head) in [(&merge, &merge), (&again, &again), (&turned, &turned)] {
                let fault = last_fix(&step, &kept, sha, head).expect_err("a merge alone");
                let why = format!("fix {sha} of answers-5.md only merges the target");
                assert!(fault.starts_with(&why), "{kind:?}: {fault}");
            }
            for sha in [&fix, &side, &brought, &edited] {
                let found = last_fix(&step, &kept, sha, &turned);
                assert_eq!(found, Ok((sha.clone(), step.pr.clone())), "{kind:?}");
            }
        }
    }

    /// #9850: a merge of the target alone is no last fix either where the
    /// target holds both its parents. A commit after it is, as is such a merge
    /// that makes a change of its own.
    #[test]
    fn a_merge_whose_parents_the_target_holds_is_no_last_fix() {
        let case = Case("target-holds");
        let [kept, merge, fix, edited] = case.ids(["kept", "merge", "fix", "edited"]);
        for kind in KINDS {
            let step = moved(case, kind, &kept, &fix);
            history(case, &step, &[&kept, &merge, &fix]);
            let fault = last_fix(&step, &kept, &merge, &fix).expect_err("a merge alone");
            let why = format!("fix {merge} of answers-5.md only merges the target");
            assert!(fault.starts_with(&why), "{kind:?}: {fault}");
            let found = last_fix(&step, &kept, &fix, &fix);
            assert_eq!(found, Ok((fix.clone(), step.pr)), "{kind:?}");

            let step = moved(case, kind, &kept, &edited);
            history(case, &step, &[&kept, &edited]);
            let found = last_fix(&step, &kept, &edited, &edited);
            assert_eq!(found, Ok((edited.clone(), step.pr)), "{kind:?}");
        }
    }

    #[derive(Parser)]
    struct WorkerCli {
        #[command(flatten)]
        args: CheckWorkerArgs,
    }

    /// A step past its cap, read at the first of `ids` and fixed in the second,
    /// its PR at the last; `ids` in order, each holding those before it.
    fn past_the_cap(case: Case, kind: ForgeKind, ids: &[&String]) -> Lifting {
        let (read, fix, head) = (ids[0], ids[1], ids[ids.len() - 1]);
        let step = moved(case, kind, read, head);
        let mut table = step.world.run.table().expect("table");
        table.get_mut("s1").expect("s1").head = vec![head.clone()];
        step.world.run.save_table(&table).expect("table");
        Gate::capped_at(&step.world.run.step_dir("s1").expect("dir"), read, fix);
        history(case, &step, ids);
        let project = step.pr.split(['#', '!']).next().expect("project");
        let mut state = step.world.forge.state();
        for (at, id) in ids.iter().enumerate() {
            for later in &ids[at + 1..] {
                let key = format!("{project}:{id}:{later}");
                state.merge_bases.insert(key, (*id).clone());
            }
        }
        drop(state);
        step
    }

    fn write(step: &Lifting, name: &str, text: &str) {
        let dir = step.world.run.step_dir("s1").expect("dir");
        fs::write(dir.join(name), text).expect("round file");
    }

    /// The gate's own line at `head`.
    fn gate_line(step: &Lifting, head: &str) -> String {
        let outcome = reviewed(&ReviewedArgs {
            run: step.world.run.dir.clone(),
            step: "s1".to_owned(),
            prs: vec![step.pr.clone()],
            heads: vec![head.to_owned()],
            merged: Vec::new(),
            fetch: false,
        });
        last(&outcome.expect("judged").lines)
    }

    /// The check a fixer runs on `answers` to round 4 before it ends.
    fn answers_check(step: &Lifting, answers: &str) -> Outcome {
        answers_check_of(step, 4, answers)
    }

    fn answers_check_of(step: &Lifting, round: u32, answers: &str) -> Outcome {
        write(step, &format!("candidate-answers-{round}.md"), answers);
        let run = step.world.run.dir.display().to_string();
        let dir = format!("{run}/steps/s1");
        let (file, findings) = (
            format!("{dir}/candidate-answers-{round}.md"),
            format!("{dir}/findings-{round}.md"),
        );
        let mut args = vec!["check", "--kind", "answers", "--run", &run, "--step", "s1"];
        args.extend(["--file", &file, "--findings", &findings, "--prs", &step.pr]);
        args.extend(["--fixed", "1", "--disputed", "0", "--later", "0"]);
        check_worker(&WorkerCli::try_parse_from(args).expect("parses").args).expect("checked")
    }

    /// `resolution` for the reserved round `round`: its lines.
    fn resolve(step: &Lifting, round: u32) -> Result<Vec<String>, String> {
        write(step, &format!("round-{round}"), "now\t-\n");
        let args = ResolutionArgs {
            run: step.world.run.dir.clone(),
            step: "s1".to_owned(),
            round,
            prs: step.pr.clone(),
        };
        resolution_with(&args, recorded_paths).map(|outcome| outcome.lines)
    }

    /// The one check after agreement of round `round`, by Codex at `head`.
    fn read_after(step: &Lifting, round: u32, head: &str) {
        let into = round + 1;
        write(
            step,
            &format!("after-{into}.md"),
            &format!("after: {round}\n"),
        );
        let codex = format!("heads: {head}\nsettled: 1\nlater: none\n");
        write(step, &format!("findings-{into}-codex.md"), &codex);
        let merged = format!("heads: {head}\nafter: {round}\nsettled: 1\nlater: none\n");
        write(step, &format!("findings-{into}.md"), &merged);
    }

    /// A PR read, then fixed past the cap: the two heads.
    fn fixed_past_the_cap(case: &'static str) -> (Case, String, String) {
        let case = Case(case);
        (case, case.id("read"), case.id("fix"))
    }

    /// #9910, acceptance 1: the fixer's file has the fix named, the target
    /// merged in after it, and the landing takes that.
    #[test]
    fn a_clean_merge_of_the_target_after_the_last_fix_lands() {
        let (case, read, fix) = fixed_past_the_cap("capped-merge");
        let head = case.id("head");
        for kind in KINDS {
            let step = past_the_cap(case, kind, &[&read, &fix, &head]);
            // The merge repairs nothing: the check says so to the fixer.
            let merge = answers_check(&step, &format!("## 1. fixed in {head}\n"));
            assert_eq!(merge.code, 1);
            assert!(
                merge.lines[0].contains("merges the target of"),
                "{:?}",
                merge.lines
            );
            let named = answers_check(&step, &format!("## 1. fixed in {fix}\n"));
            assert_eq!((named.code, named.lines.len()), (0, 1), "{:?}", named.lines);
            assert_eq!(last(&step.land()), "merged s1", "{kind:?}");
        }
    }

    /// #9910, acceptance 2: the resolution alone gets a round, and its one
    /// check lets the step land past the cap, with no new review round.
    #[test]
    fn a_resolution_by_hand_after_the_last_fix_is_held_until_it_is_read() {
        let (case, read, fix) = fixed_past_the_cap("capped-by-hand");
        let head = case.id("head");
        for kind in KINDS {
            let step = past_the_cap(case, kind, &[&read, &fix, &head]);
            let unread = "resolved by hand, and no reviewer has read that";
            // No fault of the fixer's: its owner has the resolution read.
            let named = answers_check(&step, &format!("## 1. fixed in {fix}\n"));
            assert_eq!((named.code, named.lines.len()), (0, 2), "{:?}", named.lines);
            assert!(named.lines[1].starts_with(&format!("unread {head} ")));
            let line = last(&step.land());
            assert!(
                line.starts_with("blocked no review of "),
                "{kind:?}: {line}"
            );
            assert!(line.contains(unread), "{kind:?}: {line}");
            // Naming the merge as the fix is no way past the reading, and
            // the fixer's check refuses it.
            let refused = answers_check(&step, &format!("## 1. fixed in {head}\n"));
            assert_eq!(refused.code, 1, "{:?}", refused.lines);
            assert!(refused.lines[0].contains("name the commit that makes the fix"));
            write(&step, "answers-4.md", &format!("## 1. fixed in {head}\n"));
            assert!(gate_line(&step, &head).contains(unread));
            write(&step, "answers-4.md", &format!("## 1. fixed in {fix}\n"));

            let args = ResolutionArgs {
                run: step.world.run.dir.clone(),
                step: "s1".to_owned(),
                round: 5,
                prs: step.pr.clone(),
            };
            let refused = resolution_with(&args, recorded_paths)
                .map(|_| ())
                .expect_err("no round");
            assert!(
                refused.contains("round 5 of s1 is not reserved"),
                "{refused}"
            );
            let line = format!("read {} {fix} {head} f", step.pr);
            assert_eq!(
                resolve(&step, 5).expect("written"),
                ["wrote findings-5.md".to_owned(), line]
            );
            let answer = format!("## 1. fixed in {head}: resolved by fixer; both kept\n");
            // A conflict's finding is answered with the merge.
            let named = answers_check_of(&step, 5, &answer);
            assert_eq!((named.code, named.lines.len()), (0, 1), "{:?}", named.lines);
            write(&step, "answers-5.md", &answer);
            assert!(
                gate_line(&step, &head).contains(unread),
                "answered, not read"
            );
            read_after(&step, 5, &head);
            assert_eq!(last(&step.land()), "merged s1", "{kind:?}");

            // #9971: a new conflict's record starts at the PR's head of then,
            // past the resolution. That is no reading of it either.
            let step = past_the_cap(case, kind, &[&read, &fix, &head]);
            write(
                &step,
                "findings-5.md",
                &format!("heads: {head}\n\n## 1. blocking: a conflict with main\n"),
            );
            write(&step, "answers-5.md", &answer);
            let line = gate_line(&step, &head);
            assert!(line.contains(unread), "{kind:?}: {line}");

            // With no reviewer to be had, it stays held until a later round
            // has it read.
            let step = past_the_cap(case, kind, &[&read, &fix, &head]);
            resolve(&step, 5).expect("written");
            write(&step, "answers-5.md", &answer);
            write(&step, "after-6.md", "after: 5\n");
            write(&step, "exhausted-6.md", "exhausted: 5\n");
            let line = gate_line(&step, &head);
            assert!(line.contains(unread), "{kind:?}: {line}");
            resolve(&step, 7).expect("written again");
            write(&step, "answers-7.md", &answer);
            read_after(&step, 7, &head);
            assert_eq!(last(&step.land()), "merged s1", "{kind:?}");
        }
    }

    /// A step agreed at `reviewed` whose landing conflicted, below its cap; its
    /// owner merged the target in and answers with `head`.
    fn conflicted(
        case: Case,
        kind: ForgeKind,
        [reviewed, head]: [&String; 2],
        by: &str,
    ) -> Lifting {
        let step = moved(case, kind, reviewed, head);
        history(case, &step, &[reviewed, head]);
        let output = format!("conflict {} the forge reports a conflict\n", step.pr);
        let recorded = block_on(record_landing(
            step.world.dyn_forge(),
            &step.world.run,
            "s1",
            &output,
        ))
        .expect("land-record");
        assert!(
            recorded
                .iter()
                .any(|line| line.contains("owner s1 why=conflict")),
            "{recorded:?}"
        );
        let answer = format!("## 1. fixed in {head}: resolved by {by}; both kept\n");
        write(&step, "answers-2.md", &answer);
        step
    }

    /// The owner's own landing of its PR at `head`: the last line.
    fn owner_lands(step: &Lifting, head: &str) -> String {
        set_test_locks(Some(step.world.run.dir.join("locks")));
        let landed = block_on(land_given(
            step.world.dyn_forge(),
            &step.world.pace,
            &step.world.run,
            &FakeWorkspace::default(),
            "s1",
            Some((vec![step.pr.clone()], vec![head.to_owned()])),
        ));
        set_test_locks(None);
        last(&landed.expect("land"))
    }

    /// An ordinary conflict at landing, below the cap: the owner's landing of
    /// the resolved head is refused for its change, not for the step's state,
    /// until the round's one check has read it.
    #[test]
    fn a_conflict_resolved_below_the_cap_lands_after_its_one_check() {
        let case = Case("conflict");
        let [reviewed, head] = case.ids(["reviewed", "head"]);
        for kind in KINDS {
            let step = conflicted(case, kind, [&reviewed, &head], "owner");
            let line = owner_lands(&step, &head);
            assert!(
                line.starts_with("blocked no review of "),
                "{kind:?}: {line}"
            );
            assert!(
                line.contains(&format!("whose change {head} doesn't make")),
                "{kind:?}: {line}"
            );
            let dir = step.world.run.step_dir("s1").expect("dir");
            let dir = dir.display().to_string();
            let check = |verb: &str| {
                let args = [
                    "checks", verb, "--dir", &dir, "--round", "2", "--into", "3", "codex",
                ];
                let cli = ChecksCli::try_parse_from(args).expect("parses");
                checks::checks(&cli.args).expect(verb).lines
            };
            assert_eq!(check("after"), ["codex 1"]);
            let answer = format!("heads: {head}\nsettled: 1\nlater: none\n");
            write(&step, "findings-3-codex.md", &answer);
            assert!(
                owner_lands(&step, &head).starts_with("blocked no review of "),
                "answered, not merged"
            );
            assert_eq!(check("merge")[0], "wrote findings-3.md");
            assert_eq!(owner_lands(&step, &head), "merged s1", "{kind:?}");
        }
    }

    /// A conflict of table rows alone, merged by `rows`, lands with no check:
    /// the comparison takes the merge for the reviewed change, as the replay of
    /// these commits does (`a_conflict_of_table_rows_alone_is_the_same_change`).
    #[test]
    fn a_conflict_of_table_rows_lands_with_no_check() {
        let case = Case("rows");
        let [reviewed, head] = case.ids(["reviewed", "head"]);
        for kind in KINDS {
            let step = conflicted(case, kind, [&reviewed, &head], "rows");
            step.world.forge.state().tree_judge = Some(|source, pairs| {
                if !matches!(&source.target, Target::Branch(name) if name == "main") {
                    return Err(Failure::new(FailureKind::Other, "another target"));
                }
                let rows = Case("rows").ids(["reviewed", "head"]);
                Ok(pairs
                    .iter()
                    .position(|(reviewed, head)| [reviewed, head] == [&rows[0], &rows[1]]))
            });
            assert_eq!(owner_lands(&step, &head), "merged s1", "{kind:?}");
        }
    }

    /// #9910: a fix pushed on a resolution by hand is the last fix, and the
    /// resolution's own round is answered with the merge under it.
    #[test]
    fn a_resolution_under_the_last_fix_is_read_and_lands() {
        let case = Case("capped-under-fix");
        let [read, merge, fix] = case.ids(["read", "merge", "fix"]);
        for kind in KINDS {
            let step = past_the_cap(case, kind, &[&read, &merge, &fix]);
            let answer = format!("## 1. fixed in {fix}\n");
            let named = answers_check(&step, &answer);
            assert_eq!(named.code, 0, "{:?}", named.lines);
            assert!(named.lines[1].starts_with(&format!("unread {merge} ")));
            write(&step, "answers-4.md", &answer);
            let line = format!("read {} {read} {fix} f", step.pr);
            assert_eq!(resolve(&step, 5).expect("written")[1], line);
            let answer = format!("## 1. fixed in {merge}: resolved by owner; both kept\n");
            let named = answers_check_of(&step, 5, &answer);
            assert_eq!((named.code, named.lines.len()), (0, 1), "{:?}", named.lines);
            write(&step, "answers-5.md", &answer);
            read_after(&step, 5, &fix);
            assert_eq!(last(&step.land()), "merged s1", "{kind:?}");
        }
    }

    /// #9910: a red job can be repaired by the target alone, so a merge of it
    /// answers the job's finding, one a check held open too.
    #[test]
    fn a_red_job_is_fixed_by_a_merge_of_the_target() {
        let (case, read, fix) = fixed_past_the_cap("capped-merge");
        let head = case.id("head");
        for kind in KINDS {
            let step = past_the_cap(case, kind, &[&read, &fix, &head]);
            let answer = format!("## 1. fixed in {head}\n");
            for open in [" (open after round 4)", ""] {
                let failed = format!("## 1. blocking: the job t failed{open}\nhttps://ci.test/1\n");
                write(&step, "findings-5.md", &failed);
                let named = answers_check_of(&step, 5, &answer);
                assert_eq!((named.code, named.lines.len()), (0, 1), "{:?}", named.lines);
            }
            write(&step, "answers-5.md", &answer);
            assert_eq!(last(&step.land()), "merged s1", "{kind:?}");
        }
    }

    /// #9910: a conflict a check held open or raised gets no further check, so
    /// its repair is held to the head as any last fix is.
    #[test]
    fn a_push_after_the_repair_of_a_conflict_in_a_checks_list_is_refused() {
        let (case, read, fix) = fixed_past_the_cap("capped-repair");
        let repair = case.id("repair");
        let push = case.id("push");
        for kind in KINDS {
            let step = past_the_cap(case, kind, &[&read, &fix, &repair, &push]);
            write(&step, "after-6.md", "after: 5\n");
            for (number, settled, how) in [(1, "none", "open after round 5"), (2, "1", "new")] {
                let open = format!("## {number}. blocking: a conflict with main ({how})\nshort\n");
                let text =
                    format!("heads: {fix}\nafter: 5\nsettled: {settled}\nlater: none\n{open}");
                write(&step, "findings-6.md", &text);
                let answer = |id: &str| format!("## {number}. fixed in {id}\n");
                let refused = answers_check_of(&step, 6, &answer(&repair));
                assert_eq!(refused.code, 1, "{:?}", refused.lines);
                assert!(refused.lines[0].contains("a push after the last fix"));
                let named = answers_check_of(&step, 6, &answer(&push));
                assert_eq!(named.code, 0, "{:?}", named.lines);
            }
        }
    }

    /// #9910: a PR the forge merged since its last reading is let go: a hold
    /// can't keep its resolution out, and no check stages it.
    #[test]
    fn a_resolution_in_a_pr_merged_since_its_reading_is_let_go() {
        let (case, read, fix) = fixed_past_the_cap("capped-by-hand");
        let head = case.id("head");
        let base = case.id("main");
        for kind in KINDS {
            let step = past_the_cap(case, kind, &[&read, &fix, &head]);
            let line = gate_line(&step, &head);
            assert!(line.contains(&format!("{head} merges the target of")));
            let mut state = step.world.forge.state();
            let change = state.changes.get_mut(&step.pr).expect("change");
            change.state = ChangeState::Merged;
            change.merge_commit = Some("9".repeat(40));
            change.base_commit = Some(base.clone());
            drop(state);
            for given in ["-", &head] {
                let line = gate_line(&step, given);
                assert!(line.starts_with("reviewed\ts1\t"), "{kind:?}: {line}");
            }
            // The landing gives the merged PR's full head.
            assert_eq!(last(&step.land()), "already-merged s1", "{kind:?}");
        }
    }

    /// #9910: `resolution` writes no round for a step that the landing refuses
    /// for the owner's decision.
    #[test]
    fn a_resolution_gets_no_round_while_a_decision_blocks() {
        let (case, read, fix) = fixed_past_the_cap("capped-by-hand");
        let head = case.id("head");
        for kind in KINDS {
            let step = past_the_cap(case, kind, &[&read, &fix, &head]);
            let decided = format!("## 1. fixed: enough\nfix: {read} {}\n", step.pr);
            write(&step, "decided-4.md", &decided);
            let blocked = "decided-4.md decides finding 1";
            let line = gate_line(&step, &head);
            assert!(line.contains(blocked), "{kind:?}: {line}");
            let why = resolve(&step, 5).expect_err("a blocked step");
            assert!(why.contains(blocked), "{kind:?}: {why}");
        }
    }

    /// #9910, acceptance 3: a commit past the last fix is refused as before,
    /// under a merge of the target too, and the fixer's check says it first.
    #[test]
    fn a_push_after_the_last_fix_that_is_no_merge_of_the_target_is_refused() {
        let (case, read, fix) = fixed_past_the_cap("capped-push");
        let push = case.id("push");
        let merge = case.id("merge");
        for kind in KINDS {
            for ids in [&[&read, &fix, &push][..], &[&read, &fix, &push, &merge]] {
                let step = past_the_cap(case, kind, ids);
                let refused = "a push after the last fix";
                let checked = answers_check(&step, &format!("## 1. fixed in {fix}\n"));
                assert_eq!(checked.code, 1);
                assert!(checked.lines[0].contains(refused), "{:?}", checked.lines);
                let line = last(&step.land());
                assert!(line.contains(refused), "{kind:?}: {line}");
                // Named as the fix, the last commit is what lands.
                let named = answers_check(&step, &format!("## 1. fixed in {push}\n"));
                assert_eq!(named.code, 0, "{:?}", named.lines);
            }
        }
    }

    #[test]
    fn a_changed_mode_binary_or_git_link_after_an_update_is_another_change() {
        let case = Case("changed");
        for change in ["mode", "binary", "link"] {
            let [reviewed, head] = case.ids(["reviewed", change]);
            compared(case, &reviewed, &head, Want::Changed);
        }
    }

    #[test]
    fn a_resolved_conflict_is_another_change() {
        let case = Case("conflict");
        let [reviewed, head] = case.ids(["reviewed", "head"]);
        everywhere(case, ForgeKind::GitHub, &reviewed, &head, Want::Changed);
        fetched(case, &reviewed, &head, Want::Changed);
    }

    #[test]
    fn a_change_of_300_files_or_more_is_compared_whole() {
        for (case, head, want) in [
            ("many-300", "head", Want::Same),
            ("many-301", "head", Want::Same),
            ("many-301", "more", Want::Changed),
        ] {
            let case = Case(case);
            compared(case, &case.id("reviewed"), &case.id(head), want);
        }
    }

    #[test]
    fn a_missing_object_or_an_ambiguous_base_is_no_answer() {
        let case = Case("edited");
        let (missing, head) = ("1".repeat(40), case.id("head"));
        everywhere(case, ForgeKind::GitHub, &missing, &head, Want::Unread);
        fetched(case, &missing, &head, Want::Unread);

        // `main` and `topic` each took the other's commit in.
        let case = Case("ambiguous");
        let [reviewed, head, main] = case.ids(["reviewed", "head", "main"]);
        assert_eq!(Recorded::bases(&main, &head).expect("bases").len(), 2);
        everywhere(case, ForgeKind::GitLab, &reviewed, &head, Want::Unread);
        // No later look compares them either.
        let stored = Stored::new();
        let source = stored.source(case, ForgeKind::GitLab, &head);
        let judged = first_same(&source, &[(reviewed, head)]);
        assert_eq!(judged.map_err(|it| it.kind), Err(FailureKind::SeveralBases));
    }

    /// A round file may name anything as a head: a ref of the temporary
    /// clone's own would make the candidate its own reviewed head. The gate
    /// blocks on the file before it compares anything.
    #[test]
    fn a_reviewed_head_that_is_no_full_commit_id_is_no_answer() {
        let case = Case("edited");
        let [reviewed, head] = case.ids(["reviewed", "head"]);
        let stored = Stored::new();
        for kind in KINDS {
            let source = stored.source(case, kind, &head);
            for name in ["refs/larch/head", "main", &reviewed[..12]] {
                let judged = first_same(&source, &[(name.to_owned(), head.clone())]);
                let why = format!("`{name}` is no full commit id");
                assert_eq!(judged.map_err(|it| it.detail), Err(why), "{kind:?}");
            }
            let step = moved(case, kind, &reviewed, &head);
            let dir = step.world.run.step_dir("s1").expect("dir");
            reviewed_at(&dir, "refs/larch/head");
            let judged = gate(&step, &[step.pr.as_str()], &[&head]);
            assert_eq!(judged, Want::Changed, "{kind:?}");
        }
    }

    #[test]
    fn a_conflict_of_table_rows_alone_is_the_same_change() {
        let case = Case("rows");
        let [reviewed, head] = case.ids(["reviewed", "head"]);
        let stored = Stored::new();
        assert_eq!(stored.checks_same(case, &reviewed, &head), Want::Same);
        let source = stored.source(case, ForgeKind::GitHub, &head);
        assert_eq!(first_same(&source, &[(reviewed, head)]), Ok(Some(0)));
    }

    /// What larch does so that neither a hook of the user nor a variable of the
    /// caller reaches the bare clone: `tests/checks_same.rs` does the same with the
    /// installed `git`.
    #[test]
    fn a_bare_clone_has_no_hooks_before_its_fetch_with_the_users_settings() {
        let programs = Arc::new(AnsweringRunner::new(|_| {
            Some(ProcessOutputBuilder::success().build())
        }));
        let source = ObjectSource {
            url: "https://forge.test/a/b.git".to_owned(),
            head_ref: "refs/pull/7/head".to_owned(),
            target: Target::Commit("1".repeat(40)),
        };
        let runs = tempfile::tempdir().expect("runs");
        with_test_programs(programs.clone(), || {
            Bare::fetch_beside(&source, runs.path()).expect("bare clone")
        });
        let asked = programs.asked();
        let set = |command: &AskedCommand, name| {
            let mut set = command.environment.iter();
            set.find(|(own, _)| *own == name)
                .map(|(_, value)| PathBuf::from(value))
        };
        let home = set(&asked[0], ChildEnvironment::Home).expect("a home");
        let made = home.file_name().expect("a name").to_string_lossy();
        assert!(made.starts_with("implement-epic-git-home-"), "{made}");
        let bare = asked[0].directory.join("carry.git");
        // Each command, whether it is in the bare clone, the home and the user's settings
        // that it is given, and the repository that it is told.
        let asked: Vec<_> = asked
            .iter()
            .map(|command| {
                let users = [ChildEnvironment::Home, ChildEnvironment::GitConfigGlobal]
                    .map(|name| set(command, name));
                let told = set(command, ChildEnvironment::GitDir);
                (
                    command.words.join(" "),
                    command.directory == bare,
                    users,
                    told,
                )
            })
            .collect();
        let alone = [Some(home), Some("/dev/null".into())];
        let wanted = [
            ("git init --bare carry.git", false, alone.clone(), None),
            (
                "git config --local core.hooksPath /dev/null",
                true,
                alone.clone(),
                None,
            ),
            (
                "git remote add origin https://forge.test/a/b.git",
                true,
                alone,
                None,
            ),
            (
                "git fetch --no-tags --quiet origin +refs/pull/7/head:refs/larch/head",
                true,
                [None, None],
                Some(bare),
            ),
        ]
        .map(|(line, inside, users, told)| (line.to_owned(), inside, users, told));
        assert_eq!(asked, wanted);
    }

    /// The upper PR `8` merged into the lower one's branch `feature`, which
    /// then took `main` in. An open upper PR admits nothing, whatever merge
    /// commit is claimed for it.
    #[test]
    fn a_stacks_lower_head_holding_the_upper_change_is_taken() {
        for kind in KINDS {
            for (head, want) in [("updated", Want::Same), ("other", Want::Changed)] {
                let case = Case("stack");
                let [lower, upper, head] = case.ids(["lower", "upper", head]);
                let lifted = if want == Want::Same { &head } else { &lower };
                let step = moved_lifted(case, kind, &lower, lifted, &head);
                if want == Want::Same {
                    // Only with the upper change is it the same, so the landing
                    // first asks for a carry to the reviewed head. This record
                    // answers that; it lands by the lift at the new head.
                    let carry = Carry {
                        pr: step.pr.clone(),
                        from: head.clone(),
                        to: lower.clone(),
                        not_carried: Some("another change".to_owned()),
                    };
                    write(&step, "carry-1.txt", &format!("{carry}\n"));
                }
                let forge = &step.world.forge;
                let project = names(kind).lib;
                let top = format!("{project}{}8", names(kind).change);
                forge.add_change(&top, "upper", &upper);
                let mut state = forge.state();
                let change = state.changes.get_mut(&top).expect("upper");
                "feature".clone_into(&mut change.base);
                state
                    .merge_bases
                    .insert(format!("{project}:{lower}:{upper}"), lower.clone());
                drop(state);
                let mut table = step.world.run.table().expect("table");
                let row = table.get_mut("s1").expect("s1");
                row.mr.insert(0, top.clone());
                row.head.insert(0, upper.clone());
                step.world.run.save_table(&table).expect("table");
                let heads = format!("{upper},{lower}");
                reviewed_at(&step.world.run.step_dir("s1").expect("dir"), &heads);

                let prs = [top.as_str(), step.pr.as_str()];
                let claimed = "9".repeat(40);
                let judged = gate_merged(&step, &prs, &[&upper, &head], &[&claimed, "-"]);
                assert_eq!(judged, Want::Changed, "{kind:?}: an open upper PR");
                let mut state = forge.state();
                let change = state.changes.get_mut(&top).expect("upper");
                change.state = ChangeState::Merged;
                change.merge_commit = Some(claimed);
                drop(state);

                let judged = gate(&step, &prs, &[&upper, &head]);
                assert_eq!(judged, want, "{kind:?}: the gate");
                let line = land_check(&step, &prs, &[&upper, &lower]);
                let taken = line.starts_with("approval ");
                assert_eq!(taken, want == Want::Same, "{kind:?}: {line}");
                let lines = step.land();
                let line = last(&lines);
                assert_eq!(line == "merged s1", want == Want::Same, "{kind:?}: {line}");

                // The landing's own output is recorded as it judged it, a
                // merged PR from the base commit the forge kept.
                let main = case.id("main");
                let mut state = forge.state();
                state.changes.get_mut(&step.pr).expect("lower").base_commit = Some(main);
                drop(state);
                let run = &step.world.run;
                let output = match want {
                    Want::Same => lines.join("\n"),
                    _ => format!("head {} {head} -\nblocked tries 5\n", step.pr),
                };
                let line = format!("head {} {head} ", step.pr);
                assert!(output.contains(&line), "{output}");
                block_on(record_landing(step.world.dyn_forge(), run, "s1", &output))
                    .expect("record");
                let kept = if want == Want::Same { &head } else { &lower };
                let table = run.table().expect("table");
                let heads = &table.get("s1").expect("s1").head;
                assert_eq!(heads, &[upper, kept.clone()], "{kind:?}: record");
            }
        }
    }

    /// A merged PR is compared from its recorded base, whatever `main` holds
    /// now, and the temporary clone goes with its reader.
    #[test]
    fn a_merged_prs_recorded_base_serves_and_the_clone_is_removed() {
        let case = Case("merged-pr");
        let [reviewed, base, head] = case.ids(["reviewed", "base", "head"]);
        let stored = Stored::new();
        for kind in KINDS {
            let mut source = stored.source(case, kind, &head);
            source.target = Target::Commit(base.clone());
            let pairs = [(reviewed.clone(), head.clone())];
            assert_eq!(first_same(&source, &pairs), Ok(Some(0)), "{kind:?}");

            let objects = Bare::fetch(&source).expect("bare clone");
            let dir = objects.dir().to_owned();
            assert!(dir.is_dir() && !dir.starts_with(stored.dir.path()));
            drop(objects);
            assert!(!dir.parent().expect("scratch").exists(), "removed");
        }
    }

    fn has_commit(dir: &Path, commit: &str) -> bool {
        let repository = GixRepository::open(dir).expect("open");
        let revision = Revision::new(format!("{commit}^{{commit}}"));
        repository.resolve_revision(&revision).is_ok()
    }

    /// #10045: a comparison reads the objects a step's clone has, whose lock
    /// it holds, and fetches the rest; a shallow clone, or one a cleaning
    /// holds, or one of another project, lends none.
    #[test]
    fn a_clone_of_a_run_lends_its_objects() {
        let case = Case("edited");
        let [main, reviewed, head] = case.ids(["main", "reviewed", "head"]);
        let stored = Stored::new();
        let runs = stored.dir.path().join("runs");
        let clones = runs.join("run/steps/s1/clones");
        fs::create_dir_all(&clones).expect("clones");
        let source = stored.source(case, ForgeKind::GitHub, &head);
        let unpacked = StoredGit::Changes.unpack("repo", &clones.join("s1-1"), &runs);
        unpacked.expect("a clone");
        let clone = clones.join("s1-1/.git");
        let config = fs::read_to_string(clone.join("config")).expect("config");
        let config = format!("{config}[remote \"origin\"]\n\turl = {}\n", source.url);
        fs::write(clone.join("config"), config).expect("config");
        let object = |id: &str| clone.join("objects").join(&id[..2]).join(&id[2..]);
        // What the clone lacks is fetched.
        fs::remove_file(clone.join("packed-refs")).expect("refs");
        fs::write(clone.join("refs/heads/main"), format!("{reviewed}\n")).expect("ref");
        fs::remove_file(object(&head)).expect("no head");
        let lent = |bare: &Bare| bare.dir().join("objects/info/alternates").exists();
        let holds = |bare: &Bare| [&main, &reviewed, &head].map(|id| bare.read(id).is_some());
        let cleaning = fs::File::open(&clones).expect("clones");

        let bare = Bare::fetch_beside(&source, &runs).expect("lent");
        assert!(lent(&bare));
        assert_eq!(holds(&bare), [true; 3]);
        assert!(cleaning.try_lock().is_err(), "a cleaning waits");
        // Without the lender, only what was fetched is there.
        fs::remove_file(bare.dir().join("objects/info/alternates")).expect("alternate");
        assert!(!has_commit(bare.dir(), &main), "read in place");
        assert!(has_commit(bare.dir(), &head), "fetched");
        drop(bare);

        cleaning.try_lock().expect("free again");
        let bare = Bare::fetch_beside(&source, &runs).expect("held by a cleaning");
        assert!(!lent(&bare));
        cleaning.unlock().expect("unlock");

        fs::write(clone.join("shallow"), "").expect("shallow");
        let bare = Bare::fetch_beside(&source, &runs).expect("shallow");
        assert!(!lent(&bare));
        assert_eq!(holds(&bare), [true; 3]);
        fs::remove_file(clone.join("shallow")).expect("whole");

        let other = ObjectSource {
            url: format!("{}/../repo", source.url),
            ..source
        };
        let bare = Bare::fetch_beside(&other, &runs).expect("another project");
        assert!(!lent(&bare));
    }
}
