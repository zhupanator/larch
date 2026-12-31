//! `review-first` under protocol 3 (#9552): the first round of a child's review,
//! by the two generic reviewers that `panel.tsv` names.
//!
//! The command fixes the round's inputs, starts one job and says how to wait for
//! it. Called again it goes on from the records. Nobody names a reviewer, a
//! stand-in or a round.

use super::{
    Outcome, ReviewFirstArgs, Run, Verb,
    child_inputs::{Inputs, adopt, cloned, fix, lock_file, opened, removed},
    dispatch::{Effects, LOCK, newest_job, tell, under_way, wait_line},
};
use crate::{
    implement_epic_commands::{
        account::EpicAccount,
        admission::Places,
        binding::with_forge,
        bindings,
        cleaning::clones_dir,
        clone::Git,
        review_cli::{
            call_environment,
            launching::{Launching, stoppable},
            sorting::UNCERTAIN_EXIT,
        },
        reviewers::setups_bound,
    },
    review_engine_commands::{
        child_rounds::keep_gaps,
        driving::{Admit, Ledger, Out, missed},
        keeping::{Keeper, REVIEWS},
        searching::{Asked, Ends, Searched, bound, first_call, lines as ended, search, together},
        sorting::Launcher,
    },
};
use larch_adapters::runtime::LarchRuntime;
use larch_core::{
    HeldFile, VendorProgram, account_vendor,
    implement_epic::{
        cost::prices::{Billing, PriceTable},
        settings::{cli_limits, probe_limits},
        utc_now,
    },
    review_engine::{
        call::CallId,
        conversation::{ATTEMPTS, Launched, RunsOn},
        left::Gaps,
        panel::{Level, Panel, Reviewer, SetupProbe},
        searching::{A_CLONE, Material},
        subject::{Assignment, Party, Place, Revision, Unit},
    },
};
use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

/// Exit status when not every reviewer answered or is accounted for.
const UNANSWERED_EXIT: u8 = 2;
/// Exit status of a refusal that called nobody.
const REFUSED_EXIT: u8 = 1;
/// The job's longest time. A wait for a place has no limit of its own, and a job
/// that this ends is made again.
const BUDGET_SECONDS: u32 = 24 * 3600;

const WHOLE: &str = "whole";

/// How a call begins, ends and is made: [`Ledger::admit`], [`Ledger::leave`]
/// and the launch.
type Calls<'a> = (
    &'a Admit<'a>,
    &'a (dyn Fn(&CallId) + Sync),
    &'a Launcher<'a>,
);

/// One child's first round.
struct Round<'a> {
    run: &'a Run,
    step: &'a str,
    dir: PathBuf,
    place: Place,
    panel: Panel,
    finders: Vec<(Party, Assignment)>,
}

/// Go on with the step's first round, in its job or before it.
///
/// # Errors
/// What `args` lacks or a round of protocol 3 doesn't have, and a record, a
/// forge or a clone that can't be read or written.
pub fn child_panel(run: &Run, args: &ReviewFirstArgs, root: &str, effects: &Effects<'_>) -> Verb {
    if !args.add.is_empty() || args.context_file.is_some() {
        return Err(
            "protocol 3's reviewers and their briefs are the same for every child: give no --add and no --context-file"
                .to_owned(),
        );
    }
    let round = Round::of(run, &args.step)?;
    if args.in_job {
        return round.conduct();
    }
    let waits = under_way(run, &args.step, &round.dir, effects)?;
    if !waits.is_empty() {
        return Ok(Outcome::ok(round.held_up(waits)?));
    }
    let (inputs, told, stands) = round.inputs(args, effects)?;
    let mut lines = round.panel_lines();
    lines.extend(told);
    for change in &inputs.fixed.changes {
        let revision = &change.revision;
        lines.push(format!(
            "reads {} {} {}",
            revision.of, revision.base, revision.head
        ));
    }
    let lost = round.lost(&inputs, args)?;
    let ends = round.on_record(&inputs, &lost)?;
    let said = ended(&round.finders, &ends);
    let Ok(found) = together(ends) else {
        // The line of its reviewer has the reason.
        lines.extend(said);
        return Ok(Outcome::with_code(lines, UNANSWERED_EXIT));
    };
    match found {
        // The next look tells whether somebody has to be called.
        Searched::NotLaunched(_) | Searched::Stopped | Searched::SignedOut(_) => {
            round.start(args, root, effects, lines)
        }
        Searched::Uncertain(open) => {
            lines.extend(open.iter().map(|it| {
                format!(
                    "uncertain {}: nobody knows whether {it} ran. Count it as a failed attempt with `--spent {}`",
                    it.call.reviewer, it.call.reviewer
                )
            }));
            Ok(Outcome::with_code(lines, UNCERTAIN_EXIT))
        }
        Searched::NoReviewer(_) => {
            lines.extend(said);
            lines.push("no review: no independent reviewer answered".to_owned());
            Ok(Outcome::with_code(lines, UNANSWERED_EXIT))
        }
        Searched::Done { gaps, .. } => {
            if !gaps.is_empty() {
                let place = round.place.clone();
                keep_gaps(&round.dir, &Gaps { place, gaps })?;
            }
            lines.extend(said);
            for change in inputs.fixed.changes.iter().filter(|it| it.pr.is_none()) {
                lines.push(format!(
                    "unopened {}: the answers count once its PR is open",
                    change.revision.of
                ));
            }
            let code = if stands { 0 } else { REFUSED_EXIT };
            Ok(Outcome::with_code(lines, code))
        }
    }
}

impl<'a> Round<'a> {
    fn of(run: &'a Run, step: &'a str) -> Result<Self, String> {
        let panel = Panel::shipped()?;
        let whole = Assignment::new(WHOLE)?;
        let finders = (panel.finders(Level::Child))
            .map(|one| Ok((Party::new(one.role.id)?, whole.clone())))
            .collect::<Result<_, String>>()?;
        Ok(Self {
            run,
            step,
            dir: run.step_dir(step)?,
            place: Place {
                subject: run.epic(),
                unit: Unit::Child {
                    step: step.to_owned(),
                },
                round: 1,
            },
            panel,
            finders,
        })
    }

    /// The reviewers by id, each with what it runs on, then the stand-ins.
    fn panel_lines(&self) -> Vec<String> {
        let mut lines = Vec::new();
        for (finder, _) in &self.finders {
            if let Ok(one) = self.panel.reviewer(finder) {
                lines.push(format!("panel {finder} {}", one.setup));
            }
            if let Some(other) = self.panel.substitute(finder) {
                lines.push(format!(
                    "stand-in {} for {finder} {}",
                    other.role.id, other.setup
                ));
            }
        }
        lines
    }

    /// The round's inputs, fixed now if they weren't, a line for each PR that
    /// isn't as it was reviewed, and whether the answers count for all of them.
    fn inputs(
        &self,
        args: &ReviewFirstArgs,
        effects: &Effects<'_>,
    ) -> Result<(Inputs, Vec<String>, bool), String> {
        let _held = self.held()?;
        with_forge(&self.run.epic(), async |forge, _| {
            if let Some((from, to)) = adopt(self.run, self.step, &self.place, effects)? {
                removed(&to)?;
                cloned(&from, &to, self.step).await?;
            }
            let Some(mut inputs) = Inputs::of(&self.dir, &self.place)? else {
                let fixed = fix(forge, self.run, args, &self.place).await?;
                return Ok((fixed, Vec::new(), true));
            };
            let known: Vec<_> = (inputs.fixed.changes.iter())
                .filter_map(|it| it.pr.clone())
                .collect();
            let now = opened(forge, self.run, args, &known).await?;
            let now: Vec<_> = now.into_iter().map(|(opened, _)| opened).collect();
            // Its owner may write there what the review changed.
            let mut told = inputs.fixed.described_anew(&now);
            for pr in &mut told {
                pr.insert_str(0, "changed ");
                pr.push_str(": its title or description isn't the one that was reviewed");
            }
            let Some((joined, kept)) = inputs.fixed.joined(&now) else {
                return Ok((inputs, told, true));
            };
            if joined != inputs.fixed {
                // Cut off here, the next call does all of it again.
                for (finder, assignment) in &self.finders {
                    self.read_anew(finder, assignment, &joined.revisions())?;
                }
                inputs.replace(joined)?;
            }
            told.extend(kept.iter().map(|why| {
                format!("differs {why}. The answers don't count until the PR is as it was reviewed")
            }));
            Ok((inputs, told, kept.is_empty()))
        })
    }

    /// `waits`, and the calls that keep a place of this run though nobody knows
    /// whether they run: those may be what the job waits for.
    fn held_up(&self, mut waits: Vec<String>) -> Result<Vec<String>, String> {
        for cli in [VendorProgram::Codex, VendorProgram::Claude] {
            let Some(places) = Places::of(&self.place.subject, cli)? else {
                continue;
            };
            waits.extend((places.uncertain()?).iter().map(|call| {
                format!("kept: nobody knows whether {call} runs, and it keeps its place. The review-first of its step frees it with --spent")
            }));
        }
        Ok(waits)
    }

    /// One command at a time fixes the inputs or runs the panel.
    fn held(&self) -> Result<HeldFile, String> {
        let failed = |error| format!("{}: {error}", self.dir.join(LOCK).display());
        HeldFile::lock(lock_file(&self.dir)?).map_err(failed)
    }

    /// Have the answers of `finder` read again from its replies as answers about
    /// `revisions`, which are the same commits under other names.
    fn read_anew(
        &self,
        finder: &Party,
        assignment: &Assignment,
        revisions: &[Revision],
    ) -> Result<(), String> {
        let call = first_call(&self.place, finder, assignment);
        let mut by = vec![call.clone()];
        if let Some(other) = self.panel.substitute(finder) {
            by.push(CallId {
                reviewer: Party::new(other.role.id)?,
                stands_for: Some(finder.clone()),
                ..call
            });
        }
        let root = self.root();
        self.keeper(&root).read_anew(&by, &bound(revisions)?)
    }

    fn root(&self) -> PathBuf {
        self.run.dir.join(REVIEWS)
    }

    const fn keeper<'b>(&'b self, root: &'b Path) -> Keeper<'b> {
        Keeper {
            root,
            subject: self.place.subject.as_str(),
            unit: &self.place.unit,
        }
    }

    /// The launches that `--spent` counts as failed attempts. Their places are
    /// free from now on, unless a process of theirs still runs.
    fn lost(&self, inputs: &Inputs, args: &ReviewFirstArgs) -> Result<Vec<Launched>, String> {
        if args.spent.is_empty() {
            return Ok(Vec::new());
        }
        let open = match together(self.on_record(inputs, &[])?)? {
            Searched::Uncertain(open) => open,
            _ => Vec::new(),
        };
        let mut lost = Vec::new();
        for name in &args.spent {
            let one = (open.iter().find(|it| it.call.reviewer.as_str() == name))
                .ok_or_else(|| format!("no call of {name} is uncertain"))?;
            let cli = self.panel.reviewer(&one.call.reviewer)?.setup.cli;
            if let Some(places) = Places::of(&self.place.subject, cli)? {
                places.forget(&one.call.to_string())?;
            }
            lost.push(one.clone());
        }
        Ok(lost)
    }

    /// How each search stands by the records alone. One that needs a call is
    /// `NotLaunched`.
    fn on_record(&self, inputs: &Inputs, lost: &[Launched]) -> Result<Ends, String> {
        let nobody = "it is to be called".to_owned();
        let root = self.root();
        let keeper = self.keeper(&root);
        // Without a stand-in the round goes on without a reviewer that was out.
        let given_up = |one: &Reviewer| {
            let own = (self.finders.iter()).find(|(finder, _)| finder.as_str() == one.role.id);
            let (finder, assignment) = own?;
            if self.panel.substitute(finder).is_some() {
                return None;
            }
            let dir = keeper.conversation(finder, assignment);
            missed(&dir, &first_call(&self.place, finder, assignment)).transpose()
        };
        let anyone = |one: &Reviewer| {
            given_up(one).map_or_else(
                || Ok(runs_on(one, Billing::Subscription)),
                |found| {
                    let why = found.map_or_else(|why| why, |it| it.why);
                    Err(Out::Unavailable(why))
                },
            )
        };
        self.search(
            inputs,
            lost,
            &anyone,
            (&|_, _| Err(nobody.clone()), &|_| (), &|_, _, _| {
                Err(nobody.clone())
            }),
        )
    }

    fn search(
        &self,
        inputs: &Inputs,
        lost: &[Launched],
        runs_on: &(dyn Fn(&Reviewer) -> Result<RunsOn, Out> + Sync),
        (admit, leave, launch): Calls<'_>,
    ) -> Result<Ends, String> {
        let [files, rules] = inputs.texts()?;
        let revisions = inputs.fixed.revisions();
        let account = EpicAccount::of(self.run)?;
        let root = self.root();
        let (_, key) = self.run.session();
        let name = self
            .run
            .dir
            .file_name()
            .map(|it| it.to_string_lossy().into_owned());
        let prices = PriceTable::shipped_panel()?;
        Ok(search(
            &Asked {
                attempts: [ATTEMPTS; 2],
                begin: None,
                keeper: &self.keeper(&root),
                place: &self.place,
                finders: &self.finders,
                material: &Material {
                    scope: SCOPE,
                    files: &files,
                    rules: &rules,
                    rule_lists: "",
                    revisions: &revisions,
                    holds: A_CLONE,
                    owes: &[],
                },
                panel: &self.panel,
                runs_on,
                takes_part: &[],
                holds: &|id| account.holds(id),
                ledger: Ledger {
                    session: &key,
                    run: name.as_deref().unwrap_or_default(),
                    prices: &prices,
                    now: &utc_now,
                    admit,
                    leave,
                },
                lost,
            },
            launch,
        ))
    }

    /// Start the round's job, or tell first how the last one ended.
    fn start(
        &self,
        args: &ReviewFirstArgs,
        root: &str,
        effects: &Effects<'_>,
        mut lines: Vec<String>,
    ) -> Verb {
        let round = u32::from(self.place.round);
        let newest = newest_job(&self.dir, round)?;
        if args.spent.is_empty()
            && let Some(number) = newest
            && let Some(told) = tell(&self.dir, &format!("first-{round}-{number}"))?
        {
            lines.extend(told.lines);
            lines.push("again: run the same review-first once what the lines above say is put right: it calls only who still owes an answer".to_owned());
            return Ok(Outcome::with_code(lines, told.code));
        }
        let job = format!("first-{round}-{}", newest.map_or(1, |number| number + 1));
        let run = self.run.dir.display().to_string();
        let words = [
            &format!("{root}/scripts/larch.sh"),
            "implement-epic",
            "review-first",
            "--run",
            &run,
            "--step",
            self.step,
            "--in-job",
        ];
        let words = words.map(str::to_owned);
        let started = (effects.start)(&self.dir, &job, &words, BUDGET_SECONDS)?;
        lines.push(started.trim_end().to_owned());
        lines.push(wait_line(self.run, self.step, &job));
        Ok(Outcome::ok(lines))
    }

    /// Call who still owes an answer, and end with one line a reviewer.
    fn conduct(&self) -> Verb {
        let _held = self.held()?;
        let inputs = Inputs::of(&self.dir, &self.place)?
            .ok_or("the round has no inputs: run review-first outside of its job")?;
        let account = EpicAccount::of(self.run)?;
        let mut setups = Vec::new();
        for (finder, _) in &self.finders {
            let both = [
                Some(self.panel.reviewer(finder)?),
                self.panel.substitute(finder),
            ];
            for one in both.into_iter().flatten() {
                if !setups.contains(&one.setup) {
                    setups.push(one.setup.clone());
                }
            }
        }
        let limits = probe_limits(bindings::env)?;
        let (probes, admission) = setups_bound(Some(&account), &setups, &limits)?;
        let limits = cli_limits(bindings::env)?;
        let given = call_environment();
        let commits = &inputs.commits;
        let head = (inputs.fixed.changes.last()).ok_or("nothing is to be reviewed")?;
        let head = head.revision.head.as_str();
        let clone = |call: &CallId| self.clone(call, commits, head);
        let ends = stoppable(|stop| {
            let with = (&limits, &given);
            let launching = Launching::new((self.run, self.step), &clone, with, stop);
            self.search(
                &inputs,
                &[],
                &|one| called_as(one, &probes, &admission.signed_out),
                (
                    &|call, launch| launching.admit(call, launch),
                    &|call| launching.leave(call),
                    &|call, launch, stage| launching.launch(call, launch, stage),
                ),
            )
        })??;
        let lines = ended(&self.finders, &ends);
        let code = match together(ends) {
            Ok(Searched::Done { .. }) => 0,
            Ok(Searched::Uncertain(_)) => UNCERTAIN_EXIT,
            _ => UNANSWERED_EXIT,
        };
        Ok(Outcome::with_code(lines, code))
    }

    /// The clone that the reviewer of `call` reads, at `head`, made of the
    /// round's own copy. The step's cleaning removes it: until then its session
    /// may go on in it.
    fn clone(&self, call: &CallId, commits: &Path, head: &str) -> Result<PathBuf, String> {
        let clones = clones_dir(&self.dir)?;
        let name = format!("review-{}", call.reviewer);
        let path = clones.join(&name);
        let runtime = LarchRuntime::current_thread().map_err(|error| error.to_string())?;
        runtime.block_on(async {
            if !path.is_dir() {
                cloned(commits, &path, &name).await?;
            }
            Git::new(&path).detach(head).await
        })?;
        Ok(path)
    }
}

/// What a reviewer is told of the texts beside its brief.
const SCOPE: &str = "The change carries out the issue in `issue.md`. `epic.md`, and each `issue-<n>.md` where there is one, are what the issue refers to. Each `pr-<n>.md` is the description of a change and `diff-<n>.patch` the whole change, in the order below. Where the changes go by different rules, every rule file is below the `change-<n>/` of the change that goes by it.";

fn runs_on(one: &Reviewer, billing: Billing) -> RunsOn {
    RunsOn {
        setup: one.setup.clone(),
        // `--replace-account` ends what the account before held, by its record.
        account: "epic".to_owned(),
        billing,
    }
}

/// What `one` runs on, or why it can't be called, by the job's probes and the
/// vendors in `signed_out`.
pub(in crate::implement_epic_commands) fn called_as(
    one: &Reviewer,
    probes: &[SetupProbe],
    signed_out: &BTreeSet<&'static str>,
) -> Result<RunsOn, Out> {
    if signed_out.contains(account_vendor(one.setup.cli).key()) {
        return Err(Out::SignedOut);
    }
    let probe = probes.iter().find(|probe| probe.setup == one.setup);
    let probe = probe.ok_or_else(|| Out::Unavailable("not probed".to_owned()))?;
    match &probe.unavailable {
        None => Ok(runs_on(one, probe.billing)),
        Some(why) if why.starts_with("not logged in") => Err(Out::SignedOut),
        Some(why) => Err(Out::Unavailable(why.clone())),
    }
}

#[cfg(test)]
mod called_as_tests {
    use super::*;

    /// A login that nobody is signed in to stops the review, by whatever words
    /// it was refused. Another refusal is an outage.
    #[test]
    fn a_missing_login_is_no_outage() {
        let panel = Panel::shipped().expect("the panel");
        let one = (panel.finders(Level::Child).next()).expect("a finder");
        let key = account_vendor(one.setup.cli).key();
        let found = |why: &str, signed_out: &[&'static str]| {
            let probe = SetupProbe {
                setup: one.setup.clone(),
                unavailable: Some(why.to_owned()),
                billing: Billing::Subscription,
            };
            let signed_out = signed_out.iter().copied().collect();
            called_as(one, &[probe], &signed_out).expect_err("refused")
        };
        let refusal = format!("account {key} signed-out: sign in");
        assert_eq!(found(&refusal, &[key]), Out::SignedOut);
        assert_eq!(found("not logged in (codex): none", &[]), Out::SignedOut);
        assert!(matches!(
            found("not installed", &["other"]),
            Out::Unavailable(_)
        ));
    }
}
